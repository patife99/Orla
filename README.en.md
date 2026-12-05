# ![Orla](docs/media/orla-banner.png)

[Português (Brasil)](README.md) · **English**

Orla combines a Direct3D 12 compatibility layer with the Aurora launcher for testing GTA VI on Windows.

[Play through Steam](#play-through-steam) · [Version 0.3.3](#release-notes) · [Build](#build)

## Play through Steam

You need the Aurora package for Windows and your own local copy of the game. The engine requires 64-bit Windows, a CPU with AVX2, and a Direct3D 12 GPU with Shader Model 6.6 and mesh shader support.

1. Open `OrlaLauncher.exe` from the package folder. Under **Library**, select the executable from your game installation.
2. Under **Your space → Connections**, select **Add Orla to Steam**. Open **Orla** from your Steam library. To play with a controller, enable Steam Input for the shortcut.
3. In Aurora, select **Let’s go**. On the first run, the engine translates the shaders it finds and warms the known pipelines for your GPU. It can discover additional pipelines during play and record them for the next launch.

| Default shortcut | In game |
| --- | --- |
| **F1** | Open the Orla menu |
| **F2** | Toggle mouse control |
| **F3** | Cycles the FPS panel: simple, full, off |
| **F4** | Show or hide the shortcut bar |
| **F9** | Saves a full-size picture of the frame, with the HUD, to `screenshots` in the Orla folder |

You can remap all four keys in the launcher. Orla saves logs locally for each session. Linking a Fluxer account and sending the report of each session are both optional.

## First start

The first time, Orla can only prepare the pipelines it can work out from the game's files. It finds the rest when the game asks for them, and compiles them on the spot. Until then the screen may stay black, with the game's HUD visible and the **Preparing pipelines** card showing how many are left.

1. Click **Let’s go** and wait for the preparation. The game opens by itself at the end.
2. Leave the game open for about 5 minutes, even on a black screen. Orla records every pipeline the game asks for.
3. Close the game and click **Let’s go** again. The preparation now includes what was recorded, and the picture is there from the start.

Each new place on the map may ask for pipelines not seen yet. They join the preparation of the next start.

## Release notes

**0.3.3** · December 5, 2026
- **FPS panel.** It now sits in the top-left corner and has two modes: Simple shows FPS, frame time, resolution, upscaler and frame generation; Full also shows 1% low, 0.1% low, GPU, copies per frame and VRAM. Aurora picks the mode for each session.
- **Panel numbers.** FPS counts the last second, and 1% low and 0.1% low count the last minute.
- **Draw distance.** A new Graphics setting with three choices: Console, Reduced and Minimal. The last two draw fewer distant objects; distant things appear later, and the session is outside the Portwatch standard test.
- **Extra switches.** A new Graphics field for tests, with NAME=value pairs separated by semicolons. Names that change folders, files or programs are refused, and the profile becomes Custom. Turning ORLA_COUNTED_LOOPS on, and turning it off again, each prepares the shaders again once. The first launch after turning it off translates every program again, which takes about as long as a new translator version.

- **Smooth pacing.** A new Graphics setting that holds frames that arrive too early, so the gap between them stays even and stutter goes down. It may cost a little FPS.
- **Experimental optimizations.** A new setting that turns on shortcuts in frame preparation not yet measured on every card. Off by default.
- **Measure performance.** A new Graphics setting that records, while you play, where the processor spends its time and writes it to the session folder. It costs a little FPS; off by default. While it is on, a line near **Let’s go** says so.
- **Two engines.** The package carries the normal engine, without the internal measurements, for playing, and the measuring engine, used only with Measure performance on. If the measuring engine is missing, Aurora uses the normal one and says so.
- **Pipeline list.** In Library you can export the list of pipelines your PC already knows and import someone else's. If the package includes a list, Aurora adds it at the first preparation; you can turn this off in Library. The list holds only identifiers and settings, never shaders or game files, and whatever is not in your copy of the game is left out. Only import lists from someone you trust: an imported list is added to your catalogue for good, and the game will prepare every recipe in it.
- **Radeon Software.** At every game start, Aurora ends the Radeon Software background processes, which hold graphics memory beside the game, and notes in the session record what it closed. If Windows does not allow it, the session says what to do. On by default; turn it off in Graphics.
- **Virtual memory.** When the game starts, Aurora checks how much virtual memory Windows has left. If it is short for a long session, the session shows a notice with what to do: close programs, restart the PC or make the page file larger. The notice does not stop the game.
- **Reuse textures.** The help now says what the option takes: up to about 4 GB of RAM while you play and a folder on disk that grows with every session.
- **Before you play.** On the first start Aurora shows a notice to connect to Fluxer, turn on Rich Presence and choose whether reports are sent; they are on by default and only go out with a linked account.
- **Memory.** Graphics card and RAM use goes back to the earlier policy: the engine keeps more for longer and reloads less. Maximum memory stays the same.
- **Water.** The map of where the water flows also goes back to the game's memory, like the other ocean maps.
- **Low virtual memory.** When Windows runs short of free virtual memory, Orla gives memory back at growing intervals instead of every second.
- **Shadows in the F1 menu.** Changing sun and light shadow quality in the F1 menu now takes effect from the next session, and the menu says so when you apply.

**0.3.2** · December 4, 2026

- **Full report.** With your permission, Aurora sends after each game session the performance, the graphics card and processor models, the memory, the Windows version and the settings used. Anyone who was already sending summaries has to agree again.
- **Automatic updates.** From this version on Aurora looks for new versions when it opens, downloads the signed package and installs it when you confirm, leaving your settings and cache alone.
- **Verified role.** Linking the launcher to a Fluxer account grants the verified role on the Orla server; unlinking removes it.

**0.3.1** · December 4, 2026

- The shortcut legend shows the picture key (F9).

**0.3.0** · December 4, 2026

- **New engine base.** Orla now follows the current VIctory, with its fixes for ambient light, vehicle bodywork and pipeline compile stalls.
- **Full-size pictures.** F9 saves the frame as the engine presents it, HUD included, to the `screenshots` folder.
- **In-game menu.** The F1 menu is a band across the lower part of the screen, with the settings on the left and what each one does on the right.
- **Maximum memory.** An Aurora option lets the engine use the card up to 94% of what Windows gives it and keep caches while 10% of RAM stays free.
- **Picture.** Colours beyond the target's range no longer turn black, and a texture that has not fully arrived is shown from its first complete level.
- **Report.** A session's average FPS counts only frames inside the game.

**0.2.14** · December 3, 2026

- The renderer shares simultaneous requests for the same buffer allocation. Reusing an address for a new resource invalidates the older allocation.
- In Graphics or Preparation, you can keep up to 4 GiB of texture levels for later sessions. The cache checks files on read and skips mip combinations that matched different images. This option starts disabled.
- The launcher counts pipeline recipes in one pass. Processes with no new discoveries write their logs without rereading the entire history.

**0.2.13** · December 3, 2026

- Warm-up distributes the selected threads among processes that have pipelines to prepare. The log shows the thread count for each process, including when only a few pipelines remain.
- Workers read recipes directly from a catalogue snapshot. If a file is unreadable, preparation reports the error and retains confirmed work.
- Telemetry records each texture refresh batch in the sampling interval where it finishes.

**0.2.12** · December 3, 2026

- Before launch, the engine checks the local files eligible for shader scanning. Adding or removing a file, or changing its size or modification time, triggers a new scan. Existing shader translations remain available.
- Changing only the launcher version preserves the translator fingerprint. Changes to the translator or its dependencies trigger a new check.

**0.2.11** · December 3, 2026

- The game and background warm-up coordinate writes to the shader cache. Reads verify that the record belongs to the requested shader, including when opening an older cache.
- The GPU submission thread can help finish its own batch. Pool workers continue processing other threads’ batches.
- Benchmarks save the pipeline library and session summary before exiting.

**0.2.10** · December 3, 2026

- The engine records the order in which the game requests graphics and compute pipelines. Subsequent warm-ups use that history for the same game executable and Orla version.
- Partial streaming reads preserve the identity of the mips already uploaded to the GPU. A fully resident black texture can then replace the previous texture.
- Diagnostics distinguish missed draws from effects disabled by the profile. Camera benchmarks can measure each turn separately.

**0.2.9** · December 3, 2026

- **Early start.** Once at least half the shaders and half the pipelines in the preparation batch are ready, you can start the game and continue preparation in the background. You can also wait for the whole batch.
- **Diagnostics.** The native launcher identifies Orla in its alerts and opens the sessions folder for run logs.
- **Video memory.** The engine releases resources after the GPU finishes with them even when workers submit retirement batches out of order.

**0.2.8** · December 3, 2026

- **Textures in motion.** For supported 2D textures, the engine compares mip levels and uploads only the levels that changed. A Direct3D 12 readback test verified all nine levels after two updates.
- **First scene.** During warm-up, the engine finds compute shaders in local files and records their pipeline descriptions before first use. The first launch after upgrading also rechecks existing cache records.
- **Data reads.** The engine reports the number of bytes produced by decompression and preserves the rest of a texture when a read returns fewer bytes than requested.
- **HUD.** FPS and frame time appear at the top center. The preparation indicator reflects engine activity and disappears when the queue goes idle.

To compare builds, use the same save, camera position and graphics profile. Include the build version, GPU, driver and cache state in your report. Mention whether the issue appeared while the camera was still or moving.

## Performance

Measured on version 0.2.22 in three scenes of a short route, at 3840 × 2160 output, FSR 4 Quality (2560 × 1440 input), no frame generation and no ray tracing. Version 0.3.0, on the new base, has not been measured in game yet.

| Scene | FPS |
| --- | ---: |
| Interior | 25.3 to 26.3 |
| Balcony, camera still | 20.4 to 20.8 |
| Balcony, rotating the camera | 17.4 to 17.6 |
| Average of the six measurements | 21.3 |

Test machine: AMD Radeon RX 9070 (driver 32.0.32029.2010), AMD Ryzen 7 5800X3D, 64 GB of RAM, Windows 11.

## Build

Use PowerShell on Windows, Rust with the project's pinned toolchain, Visual Studio Build Tools with **Desktop development with C++**, and Node.js 24 with npm. Run these commands from the repository root to build the engine and launch Aurora in development mode.

```powershell
cargo build --locked --profile diag -p orla --bin Orla --features diagnostics
$env:ORLA_ENGINE = (Resolve-Path 'target/diag/Orla.exe').Path
Set-Location design/launcher-concepts
npm ci
npm run desktop
```

To package Aurora, also build the normal engine with `cargo build --locked --release -p orla --bin Orla` and run `npm run build` from `design/launcher-concepts`. The Windows package is in `dist/win-unpacked` and includes `OrlaLauncher.exe`, the normal engine at `resources/native/Orla.exe` and the measuring engine at `resources/native/diag/Orla.exe`. Keep the entire directory together when copying it. To choose another output directory, use `npm run build -- --config.directories.output=PATH`.


## License

The Orla engine is based on [VIctory](https://github.com/Marvisak/VIctory) and was modified for this project. Licensed under [GPL-3.0-or-later](LICENSE).
