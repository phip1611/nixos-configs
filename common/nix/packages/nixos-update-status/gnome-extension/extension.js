// Quick settings indicator that shows whether the running NixOS system is
// up to date with its flake. All logic lives in the `nixos-update-status`
// CLI. This extension only schedules it and renders its JSON output.
//
// GNOME Shell imports this module and calls `enable()` of its default
// export when the extension is enabled, and `disable()` when it is disabled,
// e.g., while the screen is locked. `disable()` must undo everything that
// `enable()` did. See the anatomy of an extension [0] and the quick
// settings API [1].
//
// [0]: https://gjs.guide/extensions/overview/anatomy.html
// [1]: https://gjs.guide/extensions/topics/quick-settings.html

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import {
    QuickMenuToggle,
    SystemIndicator,
} from 'resource:///org/gnome/shell/ui/quickSettings.js';

// Absolute path of the CLI, substituted by Nix at build time.
const CLI = '@cli@';
// GNOME Console, substituted by Nix at build time. Updates run in it, so
// that their output is visible and `sudo` can ask for the password.
const CONSOLE = '@console@';

// The CLI decides whether a network check is due (`--refresh=auto`), so
// polling often is cheap: without network access, a run takes well below
// one second.
const POLL_INTERVAL_S = 5 * 60;
// Wait for the system switch to settle before reading the new state.
const SWITCH_DEBOUNCE_MS = 2000;
// Long lists don't fit into the menu. The CLI shows everything.
const MAX_LIST_ITEMS = 40;
// Package changes in notifications.
const MAX_NOTIFICATION_ITEMS = 4;
// User-visible name, e.g., of the quick settings tile.
const TITLE = 'NixOS Update';
// Separates the old and the new version, e.g., of the kernel.
const ARROW = '→';
// Separates the parts of the menu header's subtitle.
const DOT = ' · ';

// Symbolic icons of the icon theme, by meaning.
const ICONS = {
    update: 'folder-download-symbolic',
    stale: 'document-edit-symbolic',
    reboot: 'system-reboot-symbolic',
    error: 'dialog-warning-symbolic',
};

// A UNIX timestamp relative to now, e.g., "5 min ago".
function ago(timestamp) {
    if (!timestamp)
        return 'never';
    const seconds = Math.max(0, Date.now() / 1000 - timestamp);
    for (const [unit, size] of [['d', 86400], ['h', 3600], ['min', 60]]) {
        if (seconds >= size)
            return `${Math.floor(seconds / size)} ${unit} ago`;
    }
    return 'just now';
}

// The abbreviated git commit hash, as git shows it.
function short(rev) {
    return rev ? rev.slice(0, 7) : '?';
}

// E.g., "1 commit" and "2 commits".
function plural(n, word) {
    return `${n} ${word}${n === 1 ? '' : 's'}`;
}

// The path with the home directory as "~".
function homeRelative(path) {
    const home = GLib.get_home_dir();
    return path.startsWith(`${home}/`) ? `~${path.slice(home.length)}` : path;
}

// Copies the text to the clipboard, for pasting with Ctrl+V.
function copyToClipboard(text) {
    St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
}

// Enabled and disabled options, see `withSwitchDiff` of the common system
// module, e.g., [["services.openssh.enable", "enabled"]].
function optionRows(diff) {
    const {enabled = [], disabled = []} = diff.options ?? {};
    return [...enabled.map(name => [name, 'enabled']),
        ...disabled.map(name => [name, 'disabled'])];
}

// A menu row with a label on the left and a dimmed detail on the right.
// Rows with `copy` copy that text to the clipboard when activated, rows
// with `activate` run it.
const DetailItem = GObject.registerClass(
class DetailItem extends PopupMenu.PopupBaseMenuItem {
    _init(text, detail, {icon = null, copy = null, activate = null,
        bold = false} = {}) {
        const interactive = copy !== null || activate !== null;
        // Keep info rows reactive, as non-reactive rows look disabled.
        super._init({
            activate: interactive,
            hover: interactive,
            can_focus: interactive,
        });
        if (icon) {
            this.add_child(new St.Icon({
                icon_name: icon,
                style_class: 'popup-menu-icon',
            }));
        }
        const label = new St.Label({
            text,
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        label.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        if (bold)
            label.add_style_class_name('nixos-update-status-bold');
        this.add_child(label);
        this.label_actor = label;
        if (detail) {
            this.add_child(new St.Label({
                text: detail,
                style_class: 'nixos-update-status-detail',
                y_align: Clutter.ActorAlign.CENTER,
            }));
        }
        if (copy !== null) {
            this.accessible_name = `${text}, click to copy`;
            this.connect('activate', () => copyToClipboard(copy));
        } else if (activate !== null) {
            this.connect('activate', activate);
        }
    }
});

// An expandable menu row with a dimmed detail on the right, such as a
// time.
function subMenu(text, detail, icon = null) {
    const item = new PopupMenu.PopupSubMenuMenuItem(text, icon !== null);
    if (icon)
        item.icon.icon_name = icon;
    if (detail) {
        // Before the expander arrow.
        item.insert_child_below(new St.Label({
            text: detail,
            style_class: 'nixos-update-status-detail',
            y_align: Clutter.ActorAlign.CENTER,
        }), item._triangleBin);
    }
    return item;
}

// The quick settings tile and its menu, which shows the details.
const NixosToggle = GObject.registerClass(
class NixosToggle extends QuickMenuToggle {
    // `actions` are the callbacks of the menu actions, see `enable()`.
    _init(gicon, actions) {
        super._init({
            title: TITLE,
            gicon,
            toggleMode: false,
        });
        this._gicon = gicon;
        this._actions = actions;
        // Not a toggle: the whole tile opens the menu.
        this.connect('clicked', () => this.menu.open());
        this.menu.setHeader(gicon, TITLE);
    }

    // Rebuilds the tile and its menu from the output of `status`, or from
    // `null` while the first check runs. `busy` tells which CLI runs are
    // pending.
    render(status, busy) {
        this.menu.removeAll();
        if (!status || status.error) {
            this.checked = !!status;
            this.subtitle = status ? 'Error' : 'Checking…';
            this.menu.setHeader(this._gicon, TITLE,
                status ? 'Status unavailable' : null);
            if (status) {
                this.menu.addMenuItem(new DetailItem(status.error, 'copy',
                    {icon: ICONS.error, copy: status.error}));
            }
            this._addActions(null, busy);
            return;
        }

        const {summary, system} = status;
        // Highlight the tile when something needs action.
        this.checked = ['reboot', 'update', 'stale'].includes(summary.state);
        this.subtitle = summary.detail
            ? `${summary.title}: ${summary.detail}` : summary.title;
        this.menu.setHeader(this._gicon, summary.title,
            this._headerSubtitle(system));

        for (const r of system.rebootReasons) {
            const change = r.old ? ` ${r.old} ${ARROW} ${r.new}` : '';
            this.menu.addMenuItem(new DetailItem(
                `Reboot to apply ${r.component}${change}`, null,
                {icon: ICONS.reboot}));
        }
        // E.g., after `nixos-rebuild boot`.
        if (system.nextBoot) {
            this.menu.addMenuItem(new DetailItem(
                `Reboot into generation ${system.nextBoot.generation}`, null,
                {icon: ICONS.reboot}));
        }
        for (const error of summary.errors) {
            this.menu.addMenuItem(new DetailItem(error, 'copy',
                {icon: ICONS.error, copy: error}));
        }

        this._addLocal(status.local);
        if (status.lastUpdate) {
            const u = status.lastUpdate;
            this._addChanges(
                `Generation ${u.toGeneration}, from ${u.fromGeneration}`,
                ago(u.date), u, 'nixos-update-status diff');
        }
        this._addActions(status, busy);
    }

    // The subtitle of the menu header, e.g.,
    // "Generation 150 · 61b92aa · NixOS 26.11.20261126.3115e40".
    _headerSubtitle(system) {
        const parts = [];
        if (system.generation !== null)
            parts.push(`Generation ${system.generation}`);
        const rev = system.revision;
        if (rev) {
            const dirty = rev.endsWith('-dirty') ? '-dirty' : '';
            parts.push(`${short(rev)}${dirty}`);
        }
        if (system.nixosVersion)
            parts.push(`NixOS ${system.nixosVersion}`);
        return parts.join(DOT);
    }

    // A separator with a title, starting a menu section.
    _section(title) {
        const item = new PopupMenu.PopupSeparatorMenuItem(title);
        item.label.clutter_text.ellipsize = Pango.EllipsizeMode.MIDDLE;
        this.menu.addMenuItem(item);
    }

    // The section of the local checkout: something to pull, to apply, or to
    // commit?
    _addLocal(local) {
        if (!local)
            return;
        this._section(homeRelative(local.path));
        // Errors are listed at the top of the menu.
        if (local.error)
            return;
        if (!local.checkout) {
            this.menu.addMenuItem(new DetailItem(
                'No valid git checkout at this path', null));
            return;
        }

        // Whether there is something to pull.
        const up = local.upstream;
        if (up.behind) {
            const sub = subMenu(plural(up.behind, 'new commit'), up.upstream,
                ICONS.update);
            for (const c of up.commits) {
                sub.menu.addMenuItem(new DetailItem(
                    `${short(c.rev)} ${c.subject}`, ago(c.date),
                    {copy: c.rev}));
            }
            this.menu.addMenuItem(sub);
        } else {
            this.menu.addMenuItem(new DetailItem(up.upstream
                ? 'Nothing to pull' : 'No upstream branch', up.upstream));
        }
        // E.g., after the remote moved to the next NixOS release.
        if (up.defaultChanged) {
            this.menu.addMenuItem(new DetailItem(
                `New default branch ${up.remoteDefault}`, null,
                {icon: ICONS.update}));
        }

        // Whether there is something to rebuild.
        const a = local.applied;
        const [text, icon] = {
            'applied': ['Nothing to apply', null],
            'not-applied': [`${plural(a.ahead, 'commit')} to apply`,
                ICONS.stale],
            'behind': ['Older than the system', null],
            'unknown': ['Unknown if applied', null],
        }[a.state];
        this.menu.addMenuItem(new DetailItem(text,
            `${local.branch ?? 'detached'} at ${short(local.head)}`,
            {icon}));

        // Whether there is something to commit.
        if (local.uncommitted) {
            this.menu.addMenuItem(new DetailItem(
                plural(local.uncommitted, 'uncommitted file'), null,
                {icon: ICONS.stale}));
        }
    }

    // Enabled and disabled options, then the package changes as `dix diff`
    // shows them.
    _addChanges(title, detail, changes, cliCommand) {
        const sub = subMenu(title, detail);
        const {diff} = changes;
        if (!diff) {
            sub.menu.addMenuItem(new DetailItem(
                changes.error ?? 'No package changes known', null));
            this.menu.addMenuItem(sub);
            return;
        }
        for (const [name, change] of optionRows(diff))
            sub.menu.addMenuItem(new DetailItem(name, change, {bold: true}));
        const {packages} = diff;
        for (const p of packages.slice(0, MAX_LIST_ITEMS)) {
            sub.menu.addMenuItem(new DetailItem(`${p.name} ${p.versions}`,
                null));
        }
        if (packages.length > MAX_LIST_ITEMS) {
            sub.menu.addMenuItem(new DetailItem(
                `${packages.length - MAX_LIST_ITEMS} more`, 'copy CLI command',
                {copy: cliCommand}));
        }
        for (const line of diff.summary)
            sub.menu.addMenuItem(new DetailItem(line, null));
        this.menu.addMenuItem(sub);
    }

    // The actions at the end of the menu.
    _addActions(status, busy) {
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const local = status?.local;
        const valid = local?.checkout && !local.error;
        const fetched = valid ? `fetched ${ago(local.fetchedAt)}` : null;
        const refresh = new DetailItem(
            busy.refresh ? 'Checking…' : 'Check for updates', fetched,
            {activate: () => this._actions.refresh()});
        refresh.setSensitive(!busy.refresh);
        this.menu.addMenuItem(refresh);

        // Building a checkout that is older than the system, with nothing
        // to pull, would downgrade it.
        const downgrade = valid && local.applied.state === 'behind' &&
            !local.upstream.behind;
        if (valid && !downgrade) {
            this._addAction('Update for next boot',
                () => this._actions.update(false));
            this._addAction('Update and switch now',
                () => this._actions.update(true));
        }
    }

    // A menu row that runs `callback` when activated.
    _addAction(text, callback) {
        const item = new PopupMenu.PopupMenuItem(text);
        item.connect('activate', callback);
        this.menu.addMenuItem(item);
        return item;
    }
});

// The icon in the top bar, which owns the quick settings tile.
const NixosIndicator = GObject.registerClass(
class NixosIndicator extends SystemIndicator {
    // `icons` are the normal and the attention icon, `actions` see
    // `NixosToggle`.
    _init(icons, actions) {
        super._init();
        this._icons = icons;
        this._icon = this._addIndicator();
        this._icon.gicon = icons.normal;
        this._toggle = new NixosToggle(icons.normal, actions);
        this.quickSettingsItems.push(this._toggle);
    }

    // Shows a badge on the icon when something needs attention, and a
    // warning icon for errors.
    render(status, busy) {
        const state = status?.error ? 'error' : status?.summary?.state;
        const hasErrors = state === 'error' ||
            (state === 'unknown' && status.summary.errors.length > 0);
        const attention = ['reboot', 'update', 'stale'].includes(state);
        if (hasErrors) {
            this._icon.icon_name = ICONS.error;
        } else {
            this._icon.gicon = attention
                ? this._icons.attention : this._icons.normal;
        }
        this._toggle.render(status, busy);
    }
});

// The entry point that GNOME Shell loads, see the top of this file.
export default class NixosUpdateStatusExtension extends Extension {
    // Runs once per GNOME Shell session, unlike `enable()`.
    constructor(metadata) {
        super(metadata);
        // Kept across disable/enable, e.g., while the screen is locked, so
        // that a switch during that time is still noticed.
        this._lastSystemPath = null;
    }

    // Adds the indicator and starts the periodic and event-driven checks.
    enable() {
        this._cancellable = new Gio.Cancellable();
        this._status = null;
        this._statusJson = null;
        this._renderKey = null;
        this._busy = {status: false, refresh: false};
        this._queued = null;
        this._notificationSource = null;

        const icon = name => Gio.FileIcon.new(
            this.dir.resolve_relative_path(`icons/${name}-symbolic.svg`));
        this._icons = {
            normal: icon('nixos-update-status'),
            attention: icon('nixos-update-status-attention'),
        };
        this._indicator = new NixosIndicator(this._icons, {
            refresh: () => this._runStatus('force'),
            update: switchNow => this._update(switchNow),
        });
        Main.panel.statusArea.quickSettings.addExternalIndicator(
            this._indicator, 2);
        this._render();

        // Fresh local state whenever the user looks at quick settings. The
        // forced rebuild also updates relative times, such as "5 min ago".
        this._qsMenuId = Main.panel.statusArea.quickSettings.menu.connect(
            'open-state-changed', (_menu, open) => {
                if (!open)
                    return;
                this._renderKey = null;
                this._render();
                this._runStatus('no');
            });

        // React to `nixos-rebuild switch` without waiting for the poll.
        this._switchMonitor = Gio.File.new_for_path('/run/current-system')
            .monitor_file(Gio.FileMonitorFlags.WATCH_MOVES, null);
        this._switchMonitorId = this._switchMonitor.connect('changed', () => {
            if (this._switchTimeoutId)
                GLib.source_remove(this._switchTimeoutId);
            this._switchTimeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT,
                SWITCH_DEBOUNCE_MS, () => {
                    this._switchTimeoutId = 0;
                    this._runStatus('no');
                    return GLib.SOURCE_REMOVE;
                });
        });

        this._pollId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT,
            POLL_INTERVAL_S, () => {
                this._runStatus('auto');
                return GLib.SOURCE_CONTINUE;
            });
        this._runStatus('auto');
    }

    // Undoes everything of `enable()`.
    disable() {
        // Pending callbacks check this and drop their results.
        this._cancellable.cancel();
        this._cancellable = null;
        GLib.source_remove(this._pollId);
        if (this._switchTimeoutId)
            GLib.source_remove(this._switchTimeoutId);
        this._switchTimeoutId = 0;
        this._switchMonitor.disconnect(this._switchMonitorId);
        this._switchMonitor.cancel();
        this._switchMonitor = null;
        Main.panel.statusArea.quickSettings.menu.disconnect(this._qsMenuId);
        this._notificationSource?.destroy();
        this._notificationSource = null;
        this._indicator.quickSettingsItems.forEach(item => item.destroy());
        this._indicator.destroy();
        this._indicator = null;
        this._status = null;
        this._icons = null;
    }

    // Updates the indicator from the latest status.
    _render() {
        // Rebuilding the menu closes open submenus. Only do it when
        // something visible changed.
        const {status, refresh} = this._busy;
        const key = JSON.stringify([this._statusJson, refresh,
            !this._status && status]);
        if (key === this._renderKey)
            return;
        this._renderKey = key;
        this._indicator?.render(this._status, this._busy);
    }

    // Runs the CLI and returns its JSON output. Rejects with a
    // `Gio.IOErrorEnum.CANCELLED` error after disable().
    _spawn(args) {
        const cancellable = this._cancellable;
        return new Promise((resolve, reject) => {
            const proc = Gio.Subprocess.new([CLI, '--json', ...args],
                Gio.SubprocessFlags.STDOUT_PIPE |
                Gio.SubprocessFlags.STDERR_PIPE);
            // The CLI's timeouts bound every run. SIGTERM on disable() lets
            // it clean up its children.
            const cancelId = cancellable.connect(
                () => proc.send_signal(15));
            proc.communicate_utf8_async(null, null, (p, res) => {
                cancellable.disconnect(cancelId);
                try {
                    const [, stdout, stderr] = p.communicate_utf8_finish(res);
                    if (cancellable.is_cancelled()) {
                        reject(new GLib.Error(Gio.IOErrorEnum,
                            Gio.IOErrorEnum.CANCELLED, 'cancelled'));
                    } else if (stdout.trim()) {
                        resolve(JSON.parse(stdout));
                    } else {
                        // E.g. a Python traceback: its last line is the
                        // actual error.
                        const lines = stderr.trim().split('\n');
                        reject(new Error(lines.at(-1) || 'no output'));
                    }
                } catch (e) {
                    reject(e);
                }
            });
        });
    }

    // Runs one status check at a time. Further requests are coalesced into
    // one follow-up run with the most thorough refresh mode.
    async _runStatus(refresh) {
        const rank = {no: 0, auto: 1, force: 2};
        if (this._busy.status) {
            if (!this._queued || rank[refresh] > rank[this._queued])
                this._queued = refresh;
            return;
        }
        const cancellable = this._cancellable;
        this._busy.status = true;
        this._busy.refresh = refresh === 'force';
        this._render();
        let status;
        try {
            status = await this._spawn(['status', `--refresh=${refresh}`]);
        } catch (e) {
            status = {error: e.message};
        }
        if (cancellable.is_cancelled())
            return;
        this._busy.status = false;
        this._busy.refresh = false;
        this._setStatus(status);
        this._render();
        const next = this._queued;
        this._queued = null;
        if (next)
            this._runStatus(next);
    }

    // Pulls the checkout and builds it, see `nixos-update-status update`,
    // in a terminal that stays open until Enter, so that the output can be
    // read.
    _update(switchNow) {
        const argv = [CLI, 'update', ...(switchNow ? ['--switch'] : [])];
        const script = `${argv.map(a => GLib.shell_quote(a)).join(' ')}; ` +
            'echo; read -r -p "Press Enter to close. " _';
        try {
            Gio.Subprocess.new([CONSOLE, '--', '/bin/sh', '-c', script],
                Gio.SubprocessFlags.NONE);
        } catch (e) {
            Main.notifyError('Starting the update failed', e.message);
        }
    }

    // Takes a new status. Unchanged ones keep the menu as it is.
    _setStatus(status) {
        this._notifyOnSwitch(status);
        const json = JSON.stringify({...status, generatedAt: null});
        if (json === this._statusJson)
            return;
        this._statusJson = json;
        this._status = status;
    }

    // Shows a desktop notification from this extension.
    _notify(title, body) {
        if (!this._notificationSource) {
            this._notificationSource = new MessageTray.Source({
                title: TITLE,
                icon: this._icons.normal,
            });
            this._notificationSource.connect('destroy', () => {
                this._notificationSource = null;
            });
            Main.messageTray.add(this._notificationSource);
        }
        this._notificationSource.addNotification(new MessageTray.Notification({
            source: this._notificationSource,
            title,
            body,
        }));
    }

    // Reboot needs first, then the enabled and disabled options, then the
    // first package changes.
    _changesBody(diff, rebootReasons = []) {
        const lines = rebootReasons.map(r => r.old
            ? `Reboot needed: ${r.component} ${r.old} ${ARROW} ${r.new}`
            : `Reboot needed: ${r.component}`);
        if (diff) {
            for (const [name, change] of optionRows(diff))
                lines.push(`${name} ${change}`);
            for (const p of diff.packages.slice(0, MAX_NOTIFICATION_ITEMS))
                lines.push(`${p.name} ${p.versions}`);
            lines.push(...diff.summary);
        }
        return lines.join('\n') || null;
    }

    // After a switch or rollback, show what changed.
    async _notifyOnSwitch(status) {
        const path = status?.system?.path;
        if (!path)
            return;
        const previous = this._lastSystemPath;
        this._lastSystemPath = path;
        if (previous === null || previous === path)
            return;
        const cancellable = this._cancellable;
        let diff = null;
        try {
            // The previous system, not the previous generation: they
            // differ after a rollback.
            diff = await this._spawn(['diff', previous, path]);
        } catch {
            // Notify without details.
        }
        if (cancellable.is_cancelled())
            return;
        const generation = status.system.generation;
        this._notify(generation !== null
            ? `Switched to generation ${generation}` : 'Switched system',
        this._changesBody(diff?.error ? null : diff,
            status.system.rebootReasons));
    }
}
