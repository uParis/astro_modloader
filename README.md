# astro_modloader (Rust) + UE4SS

A mod loader for Astroneer, rewritten in Rust.

## About this fork

This is a fork of [AstroTechies/astro_modloader](https://github.com/AstroTechies/astro_modloader)
that adds support for **UE4SS mods shipped inside .pak mods** (the `enable_ue4ss`
field of the [metadata v2 standard](https://astroneermodding.readthedocs.io/en/latest/standards/metadatav2.html)),
installed the same way as AstroModLoader Classic:

- the `UE4SS/` directory at the root of the .pak is extracted to
  `%LocalAppData%\Astro\Saved\Paks\UE4SS\<mod_id>\`, and enabled in a `mods.txt` next to it;
- the shared `UEHelpers` and `AstroHelpers` Lua libraries are written to `UE4SS\shared\`
  (see [`assets/ue4ss/NOTICE.md`](astro_modloader/assets/ue4ss/NOTICE.md));
- if UE4SS is not in the game folder, it is downloaded and installed there (Windows), from
  the same build as AstroModLoader Classic
  ([atenfyr/RE-UE4SS](https://github.com/atenfyr/RE-UE4SS/releases/tag/latest));
- UE4SS is told to load mods from there with a `+ModsFolderPaths` line in
  `UE4SS-settings.ini` (Windows; under Proton the line to add is shown instead);
- a disabled mod loses its UE4SS files along with its .pak, at the next integration.

Nothing UE4SS-related happens until a mod sets `enable_ue4ss`. Paths inside a .pak (and inside
the UE4SS archive) are checked before extraction: an entry that would escape its folder is
skipped. The mod loader updates itself from this fork's releases only.

The UE4SS support lives in [`unreal_mod_manager/`](unreal_mod_manager), a copy of that crate
from [AstroTechies/unrealmodding](https://github.com/AstroTechies/unrealmodding) (MIT) with
`src/ue4ss.rs` added; every other unrealmodding crate still comes from upstream.

## Repository Status

This repository is currently in "maintenance mode." New releases may be issued to fix major bugs and provide support for newer versions of the game, but issues related to new features or minor bugs are unlikely to be reviewed.

To receive further information about other mod managers available for Astroneer, you may wish to visit the [astroneermodding.readthedocs.io](https://astroneermodding.readthedocs.io/en/latest/standards/metadatav2.html#compatibility) website.

## Installation

### Windows

Download the mod loader (`astro_modloader.exe`) from the [releases
page](https://github.com/uParis/astro_modloader/releases/latest), below the changelog.

### Linux

Download the mod loader (`astro_modloader-linux-x64`) from the [releases
page](https://github.com/uParis/astro_modloader/releases/latest), below the changelog. If the published binary is not compatible with your system, please follow the Compilation Guide below.

#### Compilation Guide
If you would like to build the mod loader yourself on Linux, follow the steps below:

- Use your distribution's package manager to install `rustup` and `git`.
- Use `rustup` to install the Rust programming language.
- If `rustup` didn't install it for you, install `build-essential` or your distro's equivalent.
- Use `cargo` to install `cargo-about`: `cargo install cargo-about --features="cli"`
- Use `git` to clone the mod loader's repository: `git clone https://github.com/AstroTechies/astro_modloader.git`
- Then build the project in the root of the repository:

```
cd astro_modloader
cargo build --release
```

The last command may take a while to run. Once it's done, the executable (`astro_modloader`) will be
in `target/release`.
