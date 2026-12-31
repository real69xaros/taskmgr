#!/bin/bash
# Installs for the current user only; no root. "./install.sh remove" undoes it.
set -e; cd "$(dirname "$0")"
B=~/.local/bin/taskmgr; D=~/.local/share/applications/taskmgr.desktop; I=~/.local/share/icons/hicolor/scalable/apps/taskmgr.svg
if [ "$1" = remove ]; then rm -f "$B" "$D" "$I" ~/.config/taskmgr.conf ~/.local/share/taskmgr/app-history.tsv; rmdir ~/.local/share/taskmgr 2>/dev/null || true; echo removed; exit; fi
[ -x target/release/taskmgr ] || cargo build --release
install -Dm755 target/release/taskmgr "$B"; install -Dm644 assets/taskmgr.svg "$I"; mkdir -p "$(dirname "$D")"
cat > "$D" <<X
[Desktop Entry]
Type=Application
Name=Task Manager
GenericName=System Monitor
Comment=Monitor apps, processes, performance and services
Exec=$B
Icon=taskmgr
Terminal=false
StartupWMClass=taskmgr
Categories=System;Monitor;
Keywords=task;process;cpu;memory;kill;performance;
X
echo installed
