# Task Manager for Linux

A Windows 11 style Task Manager written in Rust with [egui](https://github.com/emilk/egui).
It reads `/proc`, `/sys`, netlink and NVML directly, and runs without root.

## Pages

- **Processes**: apps grouped with their child processes, with CPU, memory, disk, network and GPU per process
- **Performance**: CPU (overall or per logical processor), memory, disks, network and GPUs
- **App history**, **Startup apps**, **Users**, **Details**, **Services**, **Settings**

## Install

Needs a recent stable Rust toolchain, systemd and fontconfig. Developed on CachyOS with KDE Plasma (Wayland).

```bash
./install.sh          # builds and installs into ~/.local
./install.sh remove   # uninstalls
```

Options: `taskmgr --page performance --device 1`, `taskmgr --bench`.

## Known limits

- Per-process network counts TCP only; the kernel keeps no per-socket byte counters for UDP.
- Per-process disk and network are available only for your own processes.
- Intel GPU usage is summed from readable processes, so it leaves out the compositor.
- App history is recorded only while Task Manager is open.
- Dark theme only.

## Credits

Icons: a subset of Microsoft's [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons), MIT
(see `assets/FluentSystemIcons-LICENSE`). Not affiliated with or endorsed by Microsoft.
