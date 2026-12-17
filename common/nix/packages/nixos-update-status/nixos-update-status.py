"""Show whether the running NixOS system is up to date with its flake.

Shows the package changes between system generations in an
"old -> new" style, and whether the running system needs a reboot.

This is the backend of the GNOME Shell extension of the same name, but it
works standalone in a terminal as well. It only reads local state.
"""

import argparse
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Literal, NotRequired, TypedDict

SCHEMA_VERSION = 2
PROFILES_DIR = Path(
    os.environ.get("NIXOS_UPDATE_STATUS_PROFILES", "/nix/var/nix/profiles")
)
CURRENT_SYSTEM = "/run/current-system"
BOOTED_SYSTEM = "/run/booted-system"

# Timeouts in seconds. Network operations may take a while on slow links,
# but must never block the caller forever.
TIMEOUT_LOCAL = 30
TIMEOUT_NETWORK = 120
# A package line of `dix diff`, e.g., "[U*] firefox  161.0 -> 162.0".
DIX_PACKAGE = re.compile(r"\[(..)\] (\S+)\s+(.*)")


# --------------------------------------------------------------------------
# Types of the JSON output, which the GNOME Shell extension reads


class Generation(TypedDict):
    """A system generation in the system profile."""

    number: int
    path: str
    date: int


class RebootReason(TypedDict):
    """A component that changed since boot. Versions only for the kernel."""

    component: str
    old: str | None
    new: str | None


class NextBoot(TypedDict):
    """The newest generation, which boots next but doesn't run yet, e.g.,
    after `nixos-rebuild boot`."""

    generation: int | None
    path: str
    revision: str | None


class SystemStatus(TypedDict):
    """The running system."""

    path: str | None
    bootedPath: str | None
    nixosVersion: str | None
    generation: int | None
    generationDate: int | None
    revision: str | None
    rebootReasons: list[RebootReason]
    nextBoot: NextBoot | None


class OptionChanges(TypedDict):
    """Options that were enabled or disabled between two systems."""

    enabled: list[str]
    disabled: list[str]


class DixPackage(TypedDict):
    """A package line of `dix diff`, split into its parts."""

    marker: str
    name: str
    versions: str


class Diff(TypedDict):
    """The changes between two systems."""

    text: str
    packages: list[DixPackage]
    summary: list[str]
    options: OptionChanges | None


class LastUpdate(TypedDict):
    """The changes from the previous generation to the running system."""

    fromGeneration: int
    toGeneration: int | None
    fromPath: str
    date: int | None
    diff: Diff | None
    error: str | None


class Summary(TypedDict):
    """The overall state, for the panel icon and the menu header."""

    state: Literal["reboot", "ok"]
    title: str
    detail: str | None
    items: list[str]
    errors: list[str]


class Status(TypedDict):
    """The output of `status`."""

    schemaVersion: int
    generatedAt: int
    system: SystemStatus
    lastUpdate: LastUpdate | None
    summary: NotRequired[Summary]


# --------------------------------------------------------------------------
# Helpers


class CmdError(Exception):
    """A failed command, with a message for the user."""

    def __init__(self, message: str, output: str = "") -> None:
        """`message` is for the user, `output` for details."""
        super().__init__(message)
        # The stderr and stdout of the command, if it ran.
        self.output = output


def run(
    cmd: list[str],
    *,
    cwd: str | None = None,
    timeout: int = TIMEOUT_LOCAL,
    env: dict[str, str] | None = None,
) -> str:
    """Runs a command and returns its stdout. Raises `CmdError` with the
    most relevant line of stderr if it fails."""
    full_env = dict(os.environ)
    full_env.update(env or {})
    try:
        proc = subprocess.run(
            cmd,
            # Failures raise `CmdError` below.
            check=False,
            cwd=cwd,
            env=full_env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except FileNotFoundError as e:
        raise CmdError(f"{cmd[0]}: not found") from e
    except subprocess.TimeoutExpired as e:
        raise CmdError(f"{shlex.join(cmd)}: timed out after {timeout}s") from e
    if proc.returncode != 0:
        lines = (proc.stderr or "").strip().splitlines()
        # Nix prints the actual error, indented, after the trace.
        lines = [line.strip() for line in lines if line.strip()]
        errors = [line for line in lines if line.startswith("error: ")]
        reason = (errors or lines or [f"exit code {proc.returncode}"])[-1]
        raise CmdError(
            f"{shlex.join(cmd[:2])}: {reason}", proc.stderr + proc.stdout
        )
    return proc.stdout


def realpath_or_none(path: str | Path) -> str | None:
    """The resolved path, or None if it doesn't exist."""
    try:
        return os.path.realpath(path, strict=True)
    except OSError:
        return None


# --------------------------------------------------------------------------
# Running system


def list_generations() -> list[Generation]:
    """The generations of the system profile, oldest first."""
    gens: list[Generation] = []
    for link in PROFILES_DIR.glob("system-*-link"):
        m = re.fullmatch(r"system-(\d+)-link", link.name)
        target = realpath_or_none(link)
        if not m or not target:
            continue
        gens.append(
            {
                "number": int(m.group(1)),
                "path": target,
                "date": int(link.lstat().st_mtime),
            }
        )
    return sorted(gens, key=lambda g: g["number"])


def kernel_version(toplevel: str) -> str | None:
    """The kernel version of a system, from its modules."""
    try:
        return os.listdir(os.path.join(toplevel, "kernel-modules/lib/modules"))[
            0
        ]
    except OSError, IndexError:
        return None


def reboot_reasons(
    current: str | None, booted: str | None
) -> list[RebootReason]:
    """Components that only a reboot applies.

    `switch-to-configuration` restarts or reloads everything else,
    including systemd itself via `systemctl daemon-reexec`.
    """
    if not current or not booted or current == booted:
        return []
    reasons: list[RebootReason] = []
    for component in ("kernel", "initrd", "kernel-modules"):
        old = realpath_or_none(os.path.join(booted, component))
        new = realpath_or_none(os.path.join(current, component))
        if old == new:
            continue
        if component == "kernel":
            old_v, new_v = kernel_version(booted), kernel_version(current)
        else:
            old_v = new_v = None
        reasons.append({"component": component, "old": old_v, "new": new_v})
    # A new kernel implies new modules and initrd. Don't list them twice.
    if any(r["component"] == "kernel" for r in reasons):
        reasons = [
            r
            for r in reasons
            if r["component"] not in ("initrd", "kernel-modules")
        ]
    return reasons


def configuration_revision(toplevel: str) -> str | None:
    """`system.configurationRevision` of a system, if set.

    The flake commit the system was built from, with a "-dirty" suffix
    for uncommitted changes. Only `nixos-version` of that system knows it.
    """
    try:
        out = run(
            [
                os.path.join(toplevel, "sw/bin/nixos-version"),
                "--configuration-revision",
            ]
        )
    except CmdError:
        return None
    return out.strip() or None


def system_status() -> SystemStatus:
    """The running system, see `SystemStatus`."""
    current = realpath_or_none(CURRENT_SYSTEM)
    booted = realpath_or_none(BOOTED_SYSTEM)
    gens = list_generations()
    gen = next((g for g in reversed(gens) if g["path"] == current), None)
    try:
        with open(os.path.join(current or "", "nixos-version")) as f:
            nixos_version: str | None = f.read().strip()
    except OSError:
        nixos_version = None
    return {
        "path": current,
        "bootedPath": booted,
        "nixosVersion": nixos_version,
        "generation": gen["number"] if gen else None,
        "generationDate": gen["date"] if gen else None,
        "revision": configuration_revision(current) if current else None,
        "rebootReasons": reboot_reasons(current, booted),
        "nextBoot": next_boot(current),
    }


def next_boot(current: str | None) -> NextBoot | None:
    """The newest generation, if it isn't the running one."""
    link = PROFILES_DIR / "system"
    newest = realpath_or_none(link)
    if not newest or newest == current:
        return None
    # The profile links to the newest generation, e.g., "system-42-link".
    # Its system may be the same as the one of an older generation.
    m = re.fullmatch(r"system-(\d+)-link", os.path.basename(os.readlink(link)))
    return {
        "generation": int(m.group(1)) if m else None,
        "path": newest,
        "revision": configuration_revision(newest),
    }


# --------------------------------------------------------------------------
# Closure diffs


def enabled_options(toplevel: str) -> set[str] | None:
    """The enabled options of a system, written by `withSwitchDiff` of the
    common system module, or None."""
    try:
        with open(os.path.join(toplevel, "enabled-options")) as f:
            return set(f.read().split())
    except OSError:
        return None


def option_changes(old_path: str, new_path: str) -> OptionChanges | None:
    """None if one of the systems lacks the list of enabled options."""
    old, new = enabled_options(old_path), enabled_options(new_path)
    if old is None or new is None:
        return None
    return {"enabled": sorted(new - old), "disabled": sorted(old - new)}


def diff_closures(old_path: str, new_path: str) -> Diff:
    """The changes between two systems: the output of `dix diff`, its
    package lines, and the enabled and disabled options."""
    text = run(
        ["dix", "--color=never", "diff", old_path, new_path],
        timeout=TIMEOUT_NETWORK,
    )
    lines = text.splitlines()
    matches = [m for m in map(DIX_PACKAGE.fullmatch, lines) if m]
    return {
        "text": text,
        "packages": [
            {"marker": m[1], "name": m[2], "versions": m[3]} for m in matches
        ],
        "summary": [
            line for line in lines if line.startswith(("PATHS:", "SIZE:"))
        ],
        "options": option_changes(old_path, new_path),
    }


def last_update(system: SystemStatus) -> LastUpdate | None:
    """Changes from the previous generation to the running system."""
    current = system["path"]
    gens = list_generations()
    number = system["generation"]
    candidates = [
        g
        for g in gens
        if g["path"] != current and (number is None or g["number"] < number)
    ]
    if not current or not candidates:
        return None
    prev = candidates[-1]
    diff: Diff | None = None
    error: str | None = None
    try:
        diff = diff_closures(prev["path"], current)
    except CmdError as e:
        error = str(e)
    return {
        "fromGeneration": prev["number"],
        "toGeneration": number,
        "fromPath": prev["path"],
        "date": system["generationDate"],
        "diff": diff,
        "error": error,
    }


# --------------------------------------------------------------------------
# Summary


def summarize(status: Status) -> Summary:
    """The overall state and the reasons that need attention.

    States in order of priority: "reboot" and "ok". The title names the
    state, the detail the main reason.
    """
    system = status["system"]
    details = []
    if system["rebootReasons"]:
        details.append(
            ", ".join(
                f"{r['component']} {r['old']} -> {r['new']}"
                if r["old"]
                else r["component"]
                for r in system["rebootReasons"]
            )
        )
    next_boot = system["nextBoot"]
    if next_boot:
        details.append(f"generation {next_boot['generation']} boots next")
    if not details:
        return {
            "state": "ok",
            "title": "Up to date",
            "detail": None,
            "items": [],
            "errors": [],
        }
    return {
        "state": "reboot",
        "title": "Reboot required",
        "detail": details[0],
        "items": [f"Reboot required: {d}" for d in details],
        "errors": [],
    }


def collect_status() -> Status:
    """The running system and the changes of its last update."""
    system = system_status()
    status: Status = {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": int(time.time()),
        "system": system,
        "lastUpdate": last_update(system),
    }
    status["summary"] = summarize(status)
    return status


# --------------------------------------------------------------------------
# Human-readable output


def use_color() -> bool:
    """Colors only for a terminal, and not with `NO_COLOR`."""
    return sys.stdout.isatty() and not os.environ.get("NO_COLOR")


def style(text: str, code: int | str) -> str:
    """The text with an ANSI SGR code, e.g., 1 for bold, if colors are on."""
    return f"\x1b[{code}m{text}\x1b[0m" if use_color() else text


def ago(timestamp: int | None) -> str:
    """A UNIX timestamp relative to now, e.g., "5 min ago"."""
    if not timestamp:
        return "never"
    seconds = max(0, int(time.time() - timestamp))
    for unit, size in (("d", 86400), ("h", 3600), ("min", 60)):
        if seconds >= size:
            return f"{seconds // size} {unit} ago"
    return "just now"


def print_diff(diff: Diff, indent: str = "  ") -> None:
    """The option changes and dix's summary, without the packages."""
    print_options(diff["options"], indent)
    for line in diff["summary"]:
        print(f"{indent}{line}")


def print_options(options: OptionChanges | None, indent: str = "  ") -> None:
    """The enabled and disabled options, one per line."""
    if not options:
        return
    for name in options["enabled"]:
        print(f"{indent}{style('+', 32)} {name}")
    for name in options["disabled"]:
        print(f"{indent}{style('-', 31)} {name}")


def print_status(status: Status) -> None:
    """The output of `status` in a terminal."""
    summary, system = status["summary"], status["system"]
    colors = {"ok": 32, "update": 33, "stale": 33, "reboot": 33, "unknown": 31}
    print(style(summary["title"], f"1;{colors[summary['state']]}"))
    for item in summary["items"]:
        print(f"  {item}")
    for error in summary["errors"][1:]:
        print(style(f"  error: {error}", 31))

    print(style("\nSystem", 1))
    print(
        f"  NixOS {system['nixosVersion']}, generation "
        f"{system['generation']} ({ago(system['generationDate'])})"
    )
    if system["revision"]:
        print(f"  built from {system['revision']}")

    update = status["lastUpdate"]
    if update:
        print(
            style(
                f"\nGeneration {update['toGeneration']}, from "
                f"{update['fromGeneration']} ({ago(update['date'])})",
                1,
            )
        )
        if update["diff"]:
            print_diff(update["diff"])
            print("  See `nixos-update-status diff` for the packages.")
        if update["error"]:
            print(style(f"  error: {update['error']}", 31))


# --------------------------------------------------------------------------
# CLI


def main() -> None:
    """Runs the command. Errors go to stderr, and with `--json` also to
    stdout."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--json", action="store_true", help="machine-readable output"
    )
    sub = parser.add_subparsers(dest="command")
    sub.add_parser("status", help="show the status (default)")
    p_diff = sub.add_parser(
        "diff", help="show changes between two systems (default: last update)"
    )
    p_diff.add_argument("old", nargs="?")
    p_diff.add_argument("new", nargs="?", default=CURRENT_SYSTEM)
    args = parser.parse_args()
    # Turn SIGTERM into an exception, so that `subprocess.run` kills a
    # running child, such as `dix`.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(128 + signal.SIGTERM))

    try:
        result = run_command(args)
    except Exception as e:
        message = (
            str(e) if isinstance(e, CmdError) else f"{type(e).__name__}: {e}"
        )
        if args.json:
            json.dump({"error": message}, sys.stdout)
        if not isinstance(e, CmdError):
            raise
        print(f"error: {message}", file=sys.stderr)
        sys.exit(1)
    if args.json:
        json.dump(result, sys.stdout)


def run_command(args: argparse.Namespace) -> Status | Diff:
    """Runs the command and returns its result for `--json`."""
    if args.command == "diff":
        old = args.old
        if old is None:
            update = last_update(system_status())
            if not update:
                raise CmdError("No previous generation found")
            old = update["fromPath"]
        old = realpath_or_none(old) or old
        new = realpath_or_none(args.new) or args.new
        result = diff_closures(old, new)
        if not args.json:
            print(result["text"], end="")
            if result["options"]:
                print("\nEnabled and disabled options:")
                print_options(result["options"])
        return result
    status = collect_status()
    if not args.json:
        print_status(status)
    return status


if __name__ == "__main__":
    main()
