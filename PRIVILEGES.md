# PRIVILEGES

Least privilege is the default here. Anything that runs as root, keeps broad
capabilities or a broad token must be named below, with the reason and what
limits it. CI (`ci/privgate.py`, workflow `privgate`) refuses a new or changed
unit, init script, ebuild, Dockerfile, compose file, sudo rule or workflow token
that is not named.

Line format (fields separated by `|`):

    - path-or-glob | justified | why it needs this | what limits it
    - path-or-glob | open      | why it is like this today | owner or lane

`justified` needs both a reason and a real limit. `open` is an existing gap, listed
honestly, not approved; it never covers a file added later or a new kind of
privilege on an existing file. Audit of 2026-12-22 (lane least-privilege-20261222).

## Entries

- .forgejo/workflows/android-ci.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/android-emulator.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/claims.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/desktop-os.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/desktop-windows.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/mutation.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/nightly.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/openwrt.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/play-listing.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/publish-play.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/release.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/rust-ci.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
- .forgejo/workflows/store-screenshots.yml | open | no top-level permissions: block (default token scope) (existing, not yet narrowed) | lane: least-privilege-20261222
