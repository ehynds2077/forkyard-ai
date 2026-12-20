# Agency on Windows

Windows support is a preview. It has automated checks, but has had little use on a real PC.

You need Windows 10 version 1809 or later, or Windows 11, with Git for Windows and an agent CLI, installed and signed in under the same Windows account.

Download the `.zip` from the [latest release](https://github.com/ehynds2077/agency-ai/releases/latest), extract it to a folder you want to keep, and open `agency.exe`. To update, quit Agency and replace the file.

## From source

You also need:

- Rust with the MSVC toolchain
- Visual Studio Build Tools, with the **Desktop development with C++** workload

From PowerShell, in the checkout:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\install-windows.ps1 -Launch
```

This builds a release, copies `agency.exe` to `%LOCALAPPDATA%\Programs\Agency` and adds a Start menu shortcut. It doesn't need administrator access or change your PATH. Quit Agency before running it again to update. `-DebugBuild` builds faster, and `-NoBuild` installs an existing build.

## Good to know

- **Shell.** Terminals use PowerShell 7 if you have it, otherwise Windows PowerShell. Set `AGENCY_SHELL` to the path of another native shell to change that. Git Bash's `SHELL` variable is ignored.
- **Codex versions.** If Git Bash and PowerShell find different Codex installations, compare `type -a codex` in Git Bash with `Get-Command codex -All` in PowerShell.
- **Codex home.** If you set `CODEX_HOME`, set it for Agency too.
- **WSL.** Agency can't find or control sessions running inside WSL.
- **Data** is stored in `%LOCALAPPDATA%\Agency`.
