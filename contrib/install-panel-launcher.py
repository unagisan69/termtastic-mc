#!/usr/bin/env python3
"""Install the Termtastic MC desktop entry and pin it to Raspberry Pi's panel."""

import argparse
from datetime import datetime
import os
from pathlib import Path
import re
import shutil
import socket
import stat
import tempfile
from xml.etree import ElementTree

APP_ID = "termtastic-mc"
LABWC_RULE = (
    '<windowRule identifier="lxterminal" title="*termtastic?mc*">'
    '<action name="Maximize" direction="both" /></windowRule>'
)


def update_panel(path):
    template = path if path.exists() else Path("/etc/xdg/wf-panel-pi/wf-panel-pi.ini")
    original = template.read_text()
    panel = re.search(r"(?ms)^\[panel\][^\n]*\n(.*?)(?=^\[|\Z)", original)
    if not panel:
        raise ValueError(f"No [panel] section in {template}")
    launcher_line = re.search(r"(?m)^launchers=([^\n]*)$", panel[1])
    items = launcher_line[1].split() if launcher_line else []
    if APP_ID in items:
        return

    index = items.index("meshcore-console") + 1 if "meshcore-console" in items else len(items)
    items.insert(index, APP_ID)
    launchers = "launchers=" + " ".join(items)
    if launcher_line:
        start = panel.start(1) + launcher_line.start()
        end = panel.start(1) + launcher_line.end()
        updated = original[:start] + launchers + original[end:]
    else:
        start = panel.start(1)
        updated = original[:start] + launchers + "\n" + original[start:]

    save_config(path, template, updated)


def update_labwc(path):
    template = path if path.exists() else Path("/etc/xdg/labwc/rc.xml")
    original = template.read_text()
    root = ElementTree.fromstring(original)
    rules = root.find("{*}windowRules")
    matching_rule = re.compile(r"<(?:[\w.-]+:)?windowRule\b[^>]*>.*?</(?:[\w.-]+:)?windowRule\s*>", re.S)
    for match in matching_rule.finditer(original):
        fragment = re.sub(r"(<\/?)[\w.-]+:", r"\1", match[0])
        window = ElementTree.fromstring(fragment)
        if window.get("identifier") != "lxterminal" or window.get("title") != "*termtastic?mc*":
            continue
        old_action = re.compile(
            r'<(?P<prefix>[\w.-]+:)?action\b(?=[^>]*\bname\s*=\s*["\']'
            r'(?:ToggleFullscreen|SetFullscreen)["\'])[^>]*(?:/>|>\s*</(?:[\w.-]+:)?action\s*>)'
        )
        migrated, count = old_action.subn(
            lambda action: f'<{action["prefix"] or ""}action name="Maximize" direction="both" />', match[0]
        )
        if count:
            updated = original[:match.start()] + migrated + original[match.end():]
            ElementTree.fromstring(updated)
            save_config(path, template, updated)
            return
        if any(action.get("name") == "Maximize" for action in window.findall("{*}action")):
            return

    if rules is None:
        closing = re.search(r"</(?:[\w.-]+:)?openbox_config\s*>", original)
        rule = f"<windowRules>{LABWC_RULE}</windowRules>"
    else:
        closing = re.search(r"</(?:[\w.-]+:)?windowRules\s*>", original)
        rule = LABWC_RULE
    if closing is None:
        raise ValueError(f"Could not locate the Labwc window rules in {template}")
    updated = original[:closing.start()] + "\n" + rule + "\n" + original[closing.start():]
    ElementTree.fromstring(updated)
    save_config(path, template, updated)


def save_config(path, template, updated):
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")
        shutil.copy2(path, path.with_name(f"{path.name}.before-termtastic-mc-{stamp}"))
    with tempfile.NamedTemporaryFile(dir=path.parent, mode="w", delete=False) as file:
        file.write(updated)
    Path(file.name).chmod(stat.S_IMODE(template.stat().st_mode))
    Path(file.name).replace(path)


def quote_exec(argument):
    escaped = argument.replace("%", "%%")
    for char in ('"', "`", "$"):
        escaped = escaped.replace(char, "\\" + char)
    # The desktop entry parser processes backslashes before the Exec parser.
    return '"' + escaped.replace("\\", "\\\\") + '"'


def main():
    home = Path.home()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=home / ".local/bin/termtastic-mc")
    parser.add_argument("--menu-only", action="store_true", help="Skip wf-panel-pi configuration")
    parser.add_argument("--web-port", type=int, default=8080, help="Local browser port (0 disables browser access)")
    parser.add_argument("--web-lan", action="store_true", help="Allow browser access from the local network")
    args = parser.parse_args()
    if args.web_lan and args.web_port == 0:
        parser.error("--web-lan requires an enabled browser port")
    if not 0 <= args.web_port <= 65535:
        parser.error("--web-port must be between 0 and 65535")
    binary = args.binary.expanduser().resolve()
    if not binary.is_file() or not os.access(binary, os.X_OK):
        parser.error(f"No executable client at {binary}")
    terminal = shutil.which("lxterminal")
    if not terminal:
        parser.error("LXTerminal is required for this launcher")

    data = Path(os.environ.get("XDG_DATA_HOME") or home / ".local/share")
    config = Path(os.environ.get("XDG_CONFIG_HOME") or home / ".config")
    icon = data / f"icons/hicolor/scalable/apps/{APP_ID}.svg"
    entry = data / f"applications/{APP_ID}.desktop"
    # LXTerminal accepts the executable and its arguments after -e.
    command = f"{quote_exec(terminal)} --no-remote --title={quote_exec('Termtastic MC')} -e {quote_exec(str(binary))} --aio"
    if args.web_port:
        command += f" --web {args.web_port}"
    if args.web_lan:
        hostname = socket.gethostname().split(".")[0] + ".local"
        command += f" --web-lan {quote_exec(hostname)}"
    for path in (icon, entry):
        path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(__file__).parent / "icons" / icon.name, icon)
    entry.write_text(
        "[Desktop Entry]\n"
        "Type=Application\n"
        "Name=Termtastic MC\n"
        "Comment=MeshCore terminal chat using the onboard AIO radio\n"
        f"Exec={command}\n"
        f"TryExec={binary}\n"
        f"Icon={icon}\n"
        "Terminal=false\n"
        "Categories=Network;HamRadio;\n"
    )
    if args.menu_only:
        print(f"Installed {entry}")
        return
    try:
        update_panel(config / "wf-panel-pi/wf-panel-pi.ini")
        if shutil.which("labwc"):
            update_labwc(config / "labwc/rc.xml")
    except (OSError, ValueError, ElementTree.ParseError) as error:
        parser.exit(1, f"Installed the menu entry but could not pin it: {error}\n")
    print("Installed Termtastic MC in the menu and pinned it to wf-panel-pi.")
    if shutil.which("labwc"):
        print("Run labwc --reconfigure in the desktop session to activate the maximize rule.")


if __name__ == "__main__":
    main()
