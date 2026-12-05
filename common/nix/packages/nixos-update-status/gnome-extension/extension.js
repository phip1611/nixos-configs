// Quick settings indicator that shows whether the running NixOS system is
// up to date with its flake. All logic lives in the `nixos-update-status`
// CLI. This extension only schedules it and renders its JSON output.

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

// The CLI decides whether a network check is due (`--refresh=auto`), so
// polling often is cheap: without network access, a run takes well below
// one second.
const POLL_INTERVAL_S = 5 * 60;
// While a preview builds in its systemd unit, poll for its result.
const PREVIEW_POLL_INTERVAL_S = 5;
// Wait for the system switch to settle before reading the new state.
const SWITCH_DEBOUNCE_MS = 2000;
// Long lists don't fit into the menu. The CLI shows everything.
const MAX_LIST_ITEMS = 40;
// Package changes in notifications.
const MAX_NOTIFICATION_ITEMS = 4;
const ARROW = '→';
const DOT = ' · ';

const ICONS = {
    update: 'folder-download-symbolic',
    stale: 'document-edit-symbolic',
    reboot: 'system-reboot-symbolic',
    error: 'dialog-warning-symbolic',
    web: 'web-browser-symbolic',
};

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

function short(rev) {
    return rev ? rev.slice(0, 7) : '?';
}

function plural(n, word) {
    return `${n} ${word}${n === 1 ? '' : 's'}`;
}

function formatSize(bytes) {
    const sign = bytes < 0 ? '-' : '+';
    const abs = Math.abs(bytes);
    for (const [unit, factor] of [['GiB', 2 ** 30], ['MiB', 2 ** 20]]) {
        if (abs >= factor)
            return `${sign}${(abs / factor).toFixed(1)} ${unit}`;
    }
    return `${sign}${(abs / 1024).toFixed(1)} KiB`;
}

function homeRelative(path) {
    const home = GLib.get_home_dir();
    return path.startsWith(`${home}/`) ? `~${path.slice(home.length)}` : path;
}

function copyToClipboard(text) {
    St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
}

// Same order as `rank()` in the CLI: core packages, explicitly installed
// ones, then notable and other dependency changes.
function rank(e) {
    if (e.kind === 'core')
        return 0;
    if (e.kind === 'direct')
        return 1;
    return e.major || e.direction === 'down' ? 2 : 3;
}

function diffRows(diff) {
    return [...diff.changed, ...diff.added, ...diff.removed]
        .sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
}

function versions(list) {
    return list.length ? list.join(', ') : '∅';
}

function changeText(e) {
    return `${versions(e.old)} ${ARROW} ${versions(e.new)}`;
}

function diffSummary(diff) {
    return `${diff.changed.length} changed, ${diff.added.length} added, ` +
        `${diff.removed.length} removed`;
}

function trackingText(ahead, behind, upstream) {
    const parts = [];
    if (ahead)
        parts.push(`↑${ahead}`);
    if (behind)
        parts.push(`↓${behind}`);
    return [...parts, upstream].join(' ');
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

function addInputs(menu, inputs) {
    for (const i of inputs) {
        const age = i.newLastModified ? `, ${ago(i.newLastModified)}` : '';
        menu.addMenuItem(new DetailItem(`input ${i.name}`,
            `${short(i.oldRev)} ${ARROW} ${short(i.newRev)}${age}`,
            {copy: i.newRev ?? ''}));
    }
}

const NixosToggle = GObject.registerClass(
class NixosToggle extends QuickMenuToggle {
    _init(gicon, actions) {
        super._init({
            title: 'NixOS',
            gicon,
            toggleMode: false,
        });
        this._gicon = gicon;
        this._actions = actions;
        // Not a toggle: the whole tile opens the menu.
        this.connect('clicked', () => this.menu.open());
        this.menu.setHeader(gicon, 'NixOS');
    }

    render(status, busy) {
        this.menu.removeAll();
        if (!status || status.error) {
            this.checked = !!status;
            this.subtitle = status ? 'Error' : 'Checking…';
            this.menu.setHeader(this._gicon, 'NixOS',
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
        for (const error of summary.errors) {
            this.menu.addMenuItem(new DetailItem(error, 'copy',
                {icon: ICONS.error, copy: error}));
        }

        this._addRemote(status.remote);
        this._addLocal(status.local);
        this._addPreview(status, busy);
        if (status.lastUpdate) {
            const u = status.lastUpdate;
            this._addChanges(
                `Generation ${u.toGeneration}, from ${u.fromGeneration}`,
                ago(u.date), u, 'nixos-update-status diff');
        }
        this._addActions(status, busy);
    }

    // E.g. "Generation 150 · 61b92aa · nixpkgs 8 d old": the age of
    // nixpkgs tells best how fresh the system is.
    _headerSubtitle(system) {
        const parts = [];
        if (system.generation !== null)
            parts.push(`Generation ${system.generation}`);
        const info = system.buildInfo;
        const rev = info?.rev ?? info?.dirtyRev;
        if (rev)
            parts.push(`${short(rev)}${info.dirtyRev ? '-dirty' : ''}`);
        const nixpkgs = info?.inputs?.nixpkgs;
        if (nixpkgs?.lastModified) {
            const age = ago(nixpkgs.lastModified).replace(' ago', ' old');
            parts.push(`nixpkgs ${age}`);
        } else if (system.nixosVersion) {
            parts.push(`NixOS ${system.nixosVersion}`);
        }
        return parts.join(DOT);
    }

    _section(title) {
        const item = new PopupMenu.PopupSeparatorMenuItem(title);
        item.label.clutter_text.ellipsize = Pango.EllipsizeMode.MIDDLE;
        this.menu.addMenuItem(item);
    }

    _addRemote(remote) {
        if (!remote)
            return;
        this._section(remote.url);
        const checked = `checked ${ago(remote.checkedAt)}`;
        if (!remote.rev) {
            this.menu.addMenuItem(new DetailItem('Not checked yet', checked));
            return;
        }
        if (remote.state !== 'update-available') {
            const text = {
                'up-to-date': remote.relation === 'ahead'
                    ? `System ${plural(remote.ahead, 'commit')} ahead`
                    : 'Up to date',
                'different': `Different revision ${short(remote.rev)}`,
                'unknown': `Revision ${short(remote.rev)}`,
            }[remote.state];
            this.menu.addMenuItem(new DetailItem(text, checked,
                {copy: remote.rev}));
            return;
        }
        // What the update brings: input bumps, such as nixpkgs, matter
        // more than the subjects of automated commits.
        const title = remote.behind
            ? plural(remote.behind, 'new commit')
            : `Newer revision ${short(remote.rev)}`;
        const sub = subMenu(title, checked, ICONS.update);
        addInputs(sub.menu, remote.inputs ?? []);
        for (const c of remote.commits ?? []) {
            sub.menu.addMenuItem(new DetailItem(
                `${short(c.rev)} ${c.subject}`, ago(c.date), {copy: c.rev}));
        }
        if (remote.compareUrl) {
            sub.menu.addMenuItem(new DetailItem('Show changes on GitHub',
                null, {
                    icon: ICONS.web,
                    activate: () => Gio.AppInfo.launch_default_for_uri(
                        remote.compareUrl, null),
                }));
        }
        this.menu.addMenuItem(sub);
    }

    _addLocal(local) {
        if (!local)
            return;
        this._section(homeRelative(local.path));
        if (!local.head) {
            this.menu.addMenuItem(new DetailItem(local.error ?? 'No commits',
                null, {icon: ICONS.error}));
            return;
        }

        const current = local.branches.find(b => b.current);
        let tracking = 'no upstream';
        if (current?.upstreamGone)
            tracking = 'upstream gone';
        else if (local.upstream)
            tracking = trackingText(local.ahead, local.behind, local.upstream);
        const branches = subMenu(
            `${local.branch ?? 'detached'} at ${short(local.head)}`, tracking);
        for (const b of local.branches) {
            let track = 'no upstream';
            if (b.upstreamGone)
                track = 'upstream gone';
            else if (b.upstream)
                track = trackingText(b.ahead, b.behind, b.upstream);
            branches.menu.addMenuItem(new DetailItem(b.name, track,
                {bold: b.current}));
        }
        const more = local.branchCount - local.branches.length;
        branches.menu.addMenuItem(new DetailItem(
            more > 0 ? `${more} more branches` : 'Last fetch',
            more > 0 ? `last fetch ${ago(local.fetchedAt)}`
                : ago(local.fetchedAt)));
        this.menu.addMenuItem(branches);

        // What separates the working tree from the running system.
        const details = [];
        if (local.modified)
            details.push(plural(local.modified, 'modified file'));
        const rel = local.systemRelation;
        if (local.state === 'changes' && rel?.ahead)
            details.push(plural(rel.ahead, 'new commit'));
        if (local.state === 'behind' && rel?.behind)
            details.push(`${plural(rel.behind, 'commit')} behind`);
        const [text, icon] = {
            applied: ['Applied to the system', null],
            behind: ['Older than the system', null],
            changes: ['Not applied', ICONS.stale],
            unknown: ['Unknown if applied', null],
        }[local.state ?? 'unknown'];
        this.menu.addMenuItem(new DetailItem(text, details.join(', '),
            {icon}));
        if (local.untrackedNix) {
            this.menu.addMenuItem(new DetailItem(
                `${plural(local.untrackedNix, 'untracked .nix file')} ` +
                'invisible to Nix', null, {icon: ICONS.error}));
        }
    }

    _addPreview(status, busy) {
        const p = status.preview;
        if (status.previewRunning || busy.preview) {
            this.menu.addMenuItem(new DetailItem('Building preview…',
                'copy log path', {copy: status.previewLog}));
            this._addAction('Cancel preview', () => this._actions.cancel());
        } else if (p?.error) {
            this.menu.addMenuItem(new DetailItem(
                `Preview of ${p.source} update failed`, 'copy log path',
                {icon: ICONS.error, copy: status.previewLog}));
        } else if (p) {
            this._addChanges(`Pending ${p.source} update`, ago(p.builtAt), p,
                `nixos-update-status preview ${p.source}`);
        }
    }

    // Package changes in an "old -> new" style, the most relevant first.
    _addChanges(title, detail, changes, cliCommand) {
        const sub = subMenu(title, detail);
        const {diff, inputs = []} = changes;
        addInputs(sub.menu, inputs);
        if (!diff) {
            sub.menu.addMenuItem(new DetailItem(
                changes.error ?? 'No package changes known', null));
            this.menu.addMenuItem(sub);
            return;
        }
        const rows = diffRows(diff);
        for (const e of rows.slice(0, MAX_LIST_ITEMS)) {
            sub.menu.addMenuItem(new DetailItem(e.name, changeText(e),
                {bold: e.kind !== 'dependency'}));
        }
        if (rows.length > MAX_LIST_ITEMS) {
            sub.menu.addMenuItem(new DetailItem(
                `${rows.length - MAX_LIST_ITEMS} more`, 'copy CLI command',
                {copy: `${cliCommand} --all`}));
        }
        sub.menu.addMenuItem(new DetailItem(diffSummary(diff),
            formatSize(diff.sizeDelta)));
        this.menu.addMenuItem(sub);
    }

    _addActions(status, busy) {
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const remote = status?.remote;
        const local = status?.local;
        const cfg = status?.config;
        const idle = !busy.preview && !status?.previewRunning;

        if (idle && cfg?.nixosConfiguration && !status.preview) {
            if (remote?.state === 'update-available') {
                this._addAction('Preview remote update',
                    () => this._actions.preview('remote'));
            }
            if (local?.state === 'changes') {
                this._addAction('Preview local changes',
                    () => this._actions.preview('local'));
            }
        }

        const refresh = this._addAction(
            busy.refresh ? 'Checking…' : 'Check for updates',
            () => this._actions.refresh());
        refresh.setSensitive(!busy.refresh);

        // Rebuild from the local checkout only if it has something the
        // system doesn't: an older checkout would downgrade the system.
        if (cfg?.nixosConfiguration && (cfg.remoteFlake || cfg.localPath)) {
            const useLocal = local?.state === 'changes' || !cfg.remoteFlake;
            const flake = useLocal ? cfg.localPath : cfg.remoteFlake;
            const cmd = `${cfg.rebuildCommand} ` +
                `'${flake}#${cfg.nixosConfiguration}'`;
            this._addAction(
                `Copy rebuild command (${useLocal ? 'local' : 'remote'})`,
                () => copyToClipboard(cmd));
        }
    }

    _addAction(text, callback) {
        const item = new PopupMenu.PopupMenuItem(text);
        item.connect('activate', callback);
        this.menu.addMenuItem(item);
        return item;
    }
});

const NixosIndicator = GObject.registerClass(
class NixosIndicator extends SystemIndicator {
    _init(icons, actions) {
        super._init();
        this._icons = icons;
        this._icon = this._addIndicator();
        this._icon.gicon = icons.normal;
        this._toggle = new NixosToggle(icons.normal, actions);
        this.quickSettingsItems.push(this._toggle);
    }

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
        const always = (status?.config?.panelIcon ?? 'always') === 'always';
        this._icon.visible = always || attention || hasErrors;
        this._toggle.render(status, busy);
    }
});

export default class NixosUpdateStatusExtension extends Extension {
    constructor(metadata) {
        super(metadata);
        // Kept across disable/enable, e.g., while the screen is locked, so
        // that a switch during that time is still noticed.
        this._lastSystemPath = null;
    }

    enable() {
        this._cancellable = new Gio.Cancellable();
        this._status = null;
        this._statusJson = null;
        this._renderKey = null;
        this._busy = {status: false, refresh: false, preview: false};
        this._queued = null;
        this._notificationSource = null;
        // `startedAt` of the preview result before the tracked build, or
        // undefined if no build is tracked.
        this._previewBaseline = undefined;
        this._previewPollId = 0;

        const icon = name => Gio.FileIcon.new(
            this.dir.resolve_relative_path(`icons/${name}-symbolic.svg`));
        this._icons = {
            normal: icon('nixos-update-status'),
            attention: icon('nixos-update-status-attention'),
        };
        this._indicator = new NixosIndicator(this._icons, {
            refresh: () => this._runStatus('force'),
            preview: source => {
                this._previewBaseline = this._status?.preview?.startedAt ?? 0;
                this._previewCommand(['preview', '--detach', source],
                    'Starting the preview failed');
            },
            cancel: () => {
                // No notification about the cancelled build.
                this._previewBaseline = undefined;
                this._previewCommand(['preview', '--cancel'],
                    'Cancelling the preview failed');
            },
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

    disable() {
        // Pending callbacks check this and drop their results. A running
        // preview continues in its systemd unit.
        this._cancellable.cancel();
        this._cancellable = null;
        GLib.source_remove(this._pollId);
        if (this._previewPollId)
            GLib.source_remove(this._previewPollId);
        this._previewPollId = 0;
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

    _render() {
        // Rebuilding the menu closes open submenus. Only do it when
        // something visible changed.
        const {status, refresh, preview} = this._busy;
        const key = JSON.stringify([this._statusJson, refresh, preview,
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

    _setStatus(status) {
        this._notifyOnSwitch(status);
        this._trackPreview(status);
        const json = JSON.stringify({...status, generatedAt: null});
        if (json === this._statusJson)
            return;
        this._statusJson = json;
        this._status = status;
    }

    _notify(title, body) {
        if (!this._notificationSource) {
            this._notificationSource = new MessageTray.Source({
                title: 'NixOS',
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

    // Reboot needs first, then the most relevant package changes.
    _changesBody(diff, rebootReasons = []) {
        const lines = rebootReasons.map(r => r.old
            ? `Reboot needed: ${r.component} ${r.old} ${ARROW} ${r.new}`
            : `Reboot needed: ${r.component}`);
        if (diff) {
            for (const e of diffRows(diff).slice(0, MAX_NOTIFICATION_ITEMS))
                lines.push(`${e.name} ${changeText(e)}`);
            lines.push(diffSummary(diff));
        }
        return lines.join('\n') || null;
    }

    // After a switch or rollback, show what changed in an "old -> new"
    // style.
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

    // Notifies when a preview build, which runs in its own systemd unit,
    // finishes, and polls for that while it runs. This also covers builds
    // started in a terminal, and ones that finished before the first poll.
    _trackPreview(status) {
        if (status.error)
            return;
        const running = !!status.previewRunning;
        const startedAt = status.preview?.startedAt ?? 0;
        if (running && this._previewBaseline === undefined)
            this._previewBaseline = startedAt;
        if (!running && this._previewBaseline !== undefined) {
            const p = status.preview;
            if (p && startedAt !== this._previewBaseline) {
                if (p.error) {
                    this._notify(`Preview of ${p.source} update failed`,
                        p.error);
                } else {
                    this._notify(`Preview of ${p.source} update ready`,
                        this._changesBody(p.diff, p.rebootReasons));
                }
            }
            this._previewBaseline = undefined;
        }
        if (this._previewBaseline !== undefined && !this._previewPollId) {
            this._previewPollId = GLib.timeout_add_seconds(
                GLib.PRIORITY_DEFAULT, PREVIEW_POLL_INTERVAL_S, () => {
                    this._runStatus('no');
                    if (this._previewBaseline !== undefined)
                        return GLib.SOURCE_CONTINUE;
                    this._previewPollId = 0;
                    return GLib.SOURCE_REMOVE;
                });
        }
    }

    async _previewCommand(args, failure) {
        const cancellable = this._cancellable;
        this._busy.preview = true;
        this._render();
        let error = null;
        try {
            error = (await this._spawn(args)).error ?? null;
        } catch (e) {
            error = e.message;
        }
        if (cancellable.is_cancelled())
            return;
        this._busy.preview = false;
        if (error)
            this._notify(failure, error);
        this._runStatus('no');
    }
}
