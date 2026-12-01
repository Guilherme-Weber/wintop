# Security policy

`wintop` runs as Administrator. When installed with `wintop --install`, any unelevated process in the user session can launch it elevated without a UAC prompt via the scheduled task. Issues that let an unelevated process gain administrator effects through `wintop` (such as reading or writing protected files, loading untrusted code, or tampering with the installation) are treated as high priority.

## Supported versions

Only the latest release published on [GitHub Releases](https://github.com/Guilherme-Weber/wintop/releases) receives security fixes.

## Reporting a vulnerability

Do not open a public issue. Use GitHub's private vulnerability reporting: open the repository's **Security** tab and click **Report a vulnerability**.

Include:
- The version from `wintop --version`
- Your Windows version
- Steps to reproduce
- The observed impact

Receipt is acknowledged within 7 days. Fixes ship in a new release, with credit to the reporter if requested once the fix is public.

## Scope

In scope:
- `wintop.exe`, including the auto-updater (`src/update.rs`), user-file boundary (`src/userfile.rs`), and installer (`--install` / `--uninstall`)
- Release and packaging scripts in `scripts/` and `installer/`

Out of scope:
- Vulnerabilities in PawnIO, RTSS, NVIDIA drivers, or Windows itself (report those upstream)
- Actions that already require administrator privileges
