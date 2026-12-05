# Starts the title with the settings this fork is played with (README.md, "How to run it").
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# The frame rate is capped at 30 (ORLA_FRAME_INTERVAL_MS=33.333; 0 uncaps); intro movies play (-SkipIntro / ORLA_SKIP_BINK=intro skips the starting intro only).
# -Fast, -Stream and -SoftPages (below) are on by default; -NoFast, -NoStream and -NoSoftPages leave one
# out (-NoSoftPages: the streaming path of 2026-11-27 11:55), and -Safe leaves out all three unless named.
# -Safe         without the newer, faster ways (the first thing to try when something is wrong)
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Fsr3         AMD's PC FidelityFX upscaler, FSR 3.1, in place of the title's console one (quality 2560x1440,
#               balanced 2258x1270 or performance 1920x1080 in, 3840x2160 out, the title's own output size):
#               the newest FSR 3.1.x amd_fidelityfx_upscaler_dx12.dll offers, even on a card with FSR 4. Upscaling
#               only (frame generation: -FrameGen). The DLL's folder: [paths].fidelityfx_dir in orla.toml or
#               ORLA_FIDELITYFX_DIR. The log names the version ("selected PC upscaler"), the sizes at the first
#               upscaling; the menu's Stats tab (F1) shows it under Upscaler.
# -Fsr4K        the same profiles; -FsrVersion 4 (the default: FSR 4.1.2 where AMD's SDK offers it for the card,
#               FSR 3.1 otherwise, said in the log) or 3 (FSR 3.1). -Fsr3 <profile> is -Fsr4K <profile> -FsrVersion 3.
# -Dlss         NVIDIA DLSS Super Resolution (quality/balanced/performance -> 4K) via Streamline SDK DLLs in
#               bin\streamline (or ORLA_STREAMLINE_DIR / [paths].streamline_dir). Falls back to FSR 3.1 if
#               not on an NVIDIA RTX GPU.
# -DlssFrameGen NVIDIA DLSS Frame Generation (+ Reflex, requires RTX 40/50 + Windows HAGS). Use -DlssFgMult 2|3|4
#               for 2x (RTX 40+) or 3x/4x Multi Frame Generation (RTX 50+). Implies -Dlss quality if no profile given.
# -FrameGen     with -Fsr3/-Fsr4K: AMD's FSR frame generation, a frame made between each two of the title's
#               (ORLA_FSR_FRAMEGEN=1; README.md, "Frame generation"). Needs amd_fidelityfx_framegeneration_dx12.dll
#               next to the upscaler's DLL, from the same AMD FSR SDK 2.4.0 (Kits\FidelityFX\signedbin); without
#               it the log says which file to copy and the run upscales only. The menu's Game settings tab (F1)
#               turns generation on and off while playing. The title's HUD is kept out of interpolation (a copy of
#               the picture before its UI composite; -More @{ORLA_FRAMEGEN_HUDLESS='0'} without it, the HUD then
#               smears over moving backgrounds); latency grows by about one frame. The overlay's FPS shows presented
#               frames and the title's ("real"). For an even picture cap the title at half the display's refresh:
#               -More @{ORLA_FRAME_INTERVAL_MS='16.667'} on 120 Hz. Without -FrameGen, what the menu chose last.
# -Borderless   the window over the whole primary screen without a frame, the picture at its own size in the
#               middle, black around it where the screen is wider (3840x2160 on 5120x2160: 640 columns each side);
#               without it the window keeps the picture's 16:9 inside the work area (3754x2112 there), scaled.
# -DualSense    the PS5 build's light bar, adaptive triggers and haptics on a DualSense (ORLA_DUALSENSE=1);
# -DualShock    the light bar only on a DualShock 4 (ORLA_DUALSHOCK=1). Either pad is read over HID
#               (with rumble) whether or not these are given, so Steam Input is not needed.
# -Build        target\diag (the default, the build all measurements are of) or target\release
#               Light DRED is requested by default for diag and requires --features diagnostics.
# -Fast         the renderer patches and switches measured to save time but still off by default:
#               ports 1, 2, 6 and 7, card copies from 1 MiB, uploads on their own queue, barriers
#               joined, helpers that spin briefly, 12 list threads, a copy at its place in a list
#               no longer holding up a whole submission (ORLA_PLACED_ORDER: the 17-44 ms stalls
#               while moving), the render-target pool left to the GPU (ORLA_GPU_ONLY: no guards,
#               copies or landing for it), the title's streaming page-mapping copies done beside its
#               render thread (ORLA_ASYNC_ALIAS), at most 50 ms a frame waited for new pipelines
#               (a draw whose pipeline is not made yet is left out for a frame or two instead; passes
#               over the screen still wait), DRED kept to the faulting address only, and buffers
#               shaders write through views they pick from the heap brought back to title memory
#               (ORLA_PICKED_WRITES=2: the two smoothest runs of 2026-11-27, 34 ms busy median),
#               and the title's barrier groups as precise barriers (ORLA_PRECISE_BARRIERS=1:
#               ~120 full GPU drains a frame instead of ~750; -More @{ORLA_PRECISE_BARRIERS='0'}),
#               and the title's constant buffers patched onto 256 bytes with a ring twice as big
#               (ORLA_TITLE_CBV_ALIGN=256, ORLA_TITLE_RING_PAGES=64: tables with constant
#               buffers keep the title's slots, read in place; it ended the props popping in and
#               out, 2026-11-27), and the title's texture level pump retiring finished batches
#               before it issues more (ORLA_TITLE_PUMP_RETIRE=1: a job list that touches pages
#               of the last batch no longer waits a second frame for the title to look at it; the
#               log's "title streaming" line every 5 s says how often the first list was held).
#               These are the streaming switches of the build of 2026-11-27 11:55 (c84dac9f), which
#               streamed well; with -SoftPages, -Fast also sets the three played with the software
#               page table (see -SoftPages).
#               Check the log once: "6 of 6 descriptor record stores" patched; if fewer, drop port 2
#               with -More @{ORLA_PORT_DESCRIPTORS='0'}.
# -Cbv          -Fast and port 5 as well (constant buffers read in place, and the tables that hold
#               them bound at the title's own slots instead of made afresh for every draw; needs
#               port 1, so implies -Fast). It changes every translated shader, so before the first
#               run with it (and after every build that changes the translator), in this order:
#                 scripts\play.ps1 -Cbv -Shaders      (translations with ORLA_PORT_CBV=1)
#                 scripts\play.ps1 -Cbv -Warm         (their pipelines into the driver's cache)
#                 scripts\play.ps1 -Cbv -Log -Exe ... (the run)
#               Without the first two the run makes every pipeline again and draws little.
#               The log's "renderer port 5" line and the translating threads' line ("with constant
#               buffers kept direct at the title's slots" against "tables made afresh") tell how
#               many tables it keeps direct. -More @{ORLA_PORT_CBV_TABLES='0'}: made afresh as
#               before (same translations: no new -Shaders/-Warm needed for that).
# -Stream       the title's streaming limits sized for the console raised (not measured yet, so not
#               in -Fast): a batch ring of 32 instead of 16 (ORLA_TITLE_STREAM_RING=32: the 16 were
#               all in flight while moving, and the next batch waits for the oldest on the render
#               thread) and texture job lists twice as big (ORLA_TITLE_TEX_JOB_CAPS=2: 2048 pages,
#               1024 changes, 256 new textures a frame; the 64 lists were used up while moving). The
#               log's "title streaming" line says "at most N in flight" and how many lists wait.
#               docs/title-patch-candidates.md has the evidence.
# -SoftPages    streaming through the software page table (ORLA_SOFT_PAGES=1) and the page copier's
#               rework it builds on, instead of the streaming path of 2026-11-27 11:55 that runs by default
#               (docs/streaming-paths.md: the 11:55 build loaded textures fast and never froze; every
#               build from 16:22 on streamed badly with the table off). With -Fast (or -Cbv) it also
#               sets the switches played with the table: less of our own card time between the
#               title's work (docs/card-time.md, "What was changed"): argument clamps in wider batches
#               of one group each (ORLA_INDIRECT_BATCH_WIDE=1, ORLA_CLAMP_SCAN=1) and the parts
#               of a submission prepared together sent in one call with a full wait between them
#               (ORLA_JOIN_SEND=1; the log's "parts of submissions sent in the call" line). The
#               log's first xmem line says which path runs.
#               And the title's own maps and its reads into the table
#               (ORLA_SOFT_TITLE_MAPS=2, ORLA_SOFT_WRITE_PAGES=1; docs/xbox-api-notes.md); each is
#               undone with -More, as -Fast's polls of the title's batch ring are
#               (ORLA_TITLE_PUMP_POLL, ORLA_TITLE_PUMP_WAIT_US, ORLA_TITLE_POLL_MID):
#               -More @{ORLA_SOFT_TITLE_MAPS='0'}
# -Memory       now the default (play-20261128-014526: 94 % of the budget down to 90 %), kept so
#               old command lines work; ORLA_POOL_BLOCK_MB=64 and ORLA_POOL_EVACUATE=0 undo it.
#               Sparse blocks whose textures a slot holds are also moved into fuller blocks from 80 %
#               of the budget. Before: blocks of 32 MiB instead of 64 (a
#               texture that lives long holds half as much; the model in pool.rs gives 6 % less of the
#               card for the same textures) and, from 80 % of the budget up to the policy's line,
#               blocks under half full emptied of the textures nothing holds and nothing used for 5 s
#               (ORLA_POOL_EVACUATE=1: they come back at their next use, in fuller blocks; with
#               both, 12 % less in the model, were nothing in those blocks held by a slot). The
#               log's "blocks of textures under half full" line every 5 s says how much of those
#               blocks nothing holds and how much was emptied; "video memory by what made it" says
#               where the rest of the card's memory goes.
# -Log        report the run's runtime.log under ORLA_HOME\runs (default profile: %LOCALAPPDATA%\Orla-next)
#               (outside the repository, as logs hold game data)
# -StreamLog    also write the streaming log (every DirectStorage request with its times, and each
#               second what the title's page-mapping calls cost) to the same folder, stream-<time>.log
# -Warm        instead of playing, make ahead the host pipelines earlier runs drew with
#               ("orla warm --used"), with the very settings the same switches play with, so the
#               driver's cache holds what the run will ask for. After every build, and before the
#               first run with -Cbv (run "orla shaders" with ORLA_PORT_CBV=1 before that).
#               -Exe is not needed with it.
# -WarmAll      as -Warm, for every pipeline the runs ever recorded (ORLA_PIPELINE_BOOK=1), drawn
#               with or not: what new areas will ask for. Long the first time (an hour or so); it
#               goes on where it was stopped. Run it once more after updating to the warm that keeps
#               to 8 processes: earlier warms started 21, and AMD's driver keeps what only 10
#               processes of one executable compile at a time where the runs read it. What earlier
#               warms made is made again; most of it comes from the driver's cache in a few ms
#               (2,000 in 3 s), the rest is what the runs would have compiled.
#               Do not play while a warm runs: with 10 engine processes or more, the run
#               neither finds nor keeps what the driver compiled before.
# -Shaders      instead of playing, translate every shader into the cache ("orla shaders") with
#               the very settings the same switches play with: needed before -Warm with -Cbv.
#               -Exe is not needed with it.
# -Jobs N       with -Warm/-WarmAll: N pipelines made at once (default: two thirds of the logical
#               cores), on threads of at most 8 processes (ORLA_WARM_PROCESSES); with -Shaders:
#               N translating threads (default: every core). Run "orla shaders" first after a
#               translator change, so the processes do not each translate the shaders they need.
# -More         other settings: -More @{ORLA_PANEL='1'}
# -Console      series-x (the default) or series-s: the console model the title sees. It picks its
#               resolution and memory budgets by it. With -Fsr3/-Fsr4K (and -FrameGen) on series-s the PC
#               upscaler replaces the console's own FidelityFX and the output is the console's own,
#               1920x1080 (quality 1280x720, balanced 1129x635 or performance 960x540 in). Series S mode
#               takes no larger output: -More @{ORLA_OUTPUT='2560x1440'} or '3840x2160' is refused with a
#               message (the title dies while starting with them); '1664x936' and '1280x720' are taken, and
#               'native' on a larger monitor gives 1920x1080.
#               resolution and memory budgets by it.
# -Engine       path to an alternate Orla engine
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
param(
    [string]$Exe,
    [string]$Engine,
    [ref]$RunLogPath,
    [switch]$Safe,
    [switch]$RayTracing,
    [ValidateSet('native', 'quality', 'balanced', 'performance', 'ultra-performance')][string]$Fsr4K,
    [ValidateSet('native', 'quality', 'balanced', 'performance', 'ultra-performance')][string]$Fsr3,
    [ValidateSet('3', '3.1', '4')][string]$FsrVersion = '4',
    [ValidateSet('native', 'quality', 'balanced', 'performance', 'ultra-performance')][string]$Dlss,
    [switch]$FrameGen,
    [switch]$DlssFrameGen,
    [ValidateSet('2', '3', '4')][string]$DlssFgMult = '2',
    [switch]$Borderless,
    [switch]$SkipIntro,
    [switch]$DualSense,
    [switch]$DualShock,
    [ValidateSet('series-x', 'series-s')][string]$Console,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [switch]$Fast,
    [switch]$NoFast,
    [switch]$Cbv,
    [switch]$Stream,
    [switch]$NoStream,
    [switch]$SoftPages,
    [switch]$NoSoftPages,
    [switch]$Memory,
    [switch]$GpuOpt,
    [switch]$NoGpuOpt,
    [switch]$Nvidia,
    [switch]$NoNvidia,
    [switch]$PcQuality,
    [switch]$NoPcQuality,
    [switch]$Log,
    [switch]$StreamLog,
    [switch]$Warm,
    [switch]$WarmAll,
    [switch]$Shaders,
    [int]$Jobs = 0,
    [hashtable]$More = @{}
)
. (Join-Path $PSScriptRoot 'orla-paths.ps1')
$profileOverride = if ($More.ContainsKey('ORLA_HOME')) { $More['ORLA_HOME'] } else { $env:ORLA_HOME }
$profileDir = Get-OrlaProfilePath $profileOverride
if ($WarmAll) { $Warm = $true }
# -Fast, -Stream and -SoftPages are the defaults (2026-11-28: every run is played with them);
# -NoFast, -NoStream, -NoSoftPages leave one out, -Safe leaves out all three unless named.
if (-not $Safe) {
    if (-not $NoFast) { $Fast = $true }
    if (-not $NoStream) { $Stream = $true }
    if (-not $NoSoftPages) { $SoftPages = $true }
    if (-not $NoGpuOpt) { $GpuOpt = $true }
    if (-not $NoPcQuality) { $PcQuality = $true }
}
if ($NoFast) { $Fast = $false }
if ($NoStream) { $Stream = $false }
if ($NoSoftPages) { $SoftPages = $false }
if ($NoGpuOpt) { $GpuOpt = $false }
if ($NoPcQuality) { $PcQuality = $false }
# Auto-detect NVIDIA GPU unless -Nvidia or -NoNvidia was explicitly passed.
if (-not $Nvidia -and -not $NoNvidia) {
    try {
        $gpus = @(Get-CimInstance -ClassName Win32_VideoController -ErrorAction Stop | Where-Object { $_.PNPDeviceID -like 'PCI\VEN_*' })
        $pick = $null
        if ($env:ORLA_D3D12_ADAPTER) {
            $want = $env:ORLA_D3D12_ADAPTER.Trim()
            $pick = $gpus | Where-Object { $_.Name -like "*$want*" } | Select-Object -First 1
        }
        if (-not $pick) {
            $pick = $gpus | Sort-Object -Property @{ Expression = { if ($_.PNPDeviceID -match 'VEN_(10DE|1002)') { 1 } else { 0 } }; Descending = $true }, @{ Expression = { [uint64]$_.AdapterRAM }; Descending = $true } | Select-Object -First 1
        }
        if ($pick -and $pick.PNPDeviceID -match 'VEN_10DE') { $Nvidia = $true }
    } catch {}
}
if ($NoNvidia) { $Nvidia = $false }
if (-not $Warm -and -not $Shaders -and -not $Exe) { Write-Host "-Exe <path of your own copy's executable> is needed (or -Warm, -Shaders)."; exit 1 }
$settings = @{
    ORLA_TEXTURE_NO_WAIT = '1'; ORLA_RELAY_COPY = '1'
    ORLA_AMBIENT = '0.8'
    # The title's own 30 fps cap, for steady pacing while the frame takes more than 33 ms at times.
    # -More @{ORLA_FRAME_INTERVAL_MS='0'} uncaps it, '16.667' for 60 (also live in the menu).
    ORLA_FRAME_INTERVAL_MS = '33.333'
}
# The cap the menu was set to last (F1; -More @{ORLA_FRAME_INTERVAL_MS=...} wins over it).
$saved = Join-Path $profileDir 'overlay.txt'
if (-not (Test-Path -LiteralPath $saved)) { $saved = Get-OrlaLegacyPath 'overlay.txt' $profileOverride }
if ($saved) {
    $cap = Select-String -LiteralPath $saved -Pattern '^\s*frame_interval_ms\s*=\s*([0-9.]+)\s*$' | Select-Object -Last 1
    if ($cap) { $settings.ORLA_FRAME_INTERVAL_MS = $cap.Matches[0].Groups[1].Value }
}
if ($Build -eq 'diag') { $settings.ORLA_D3D12_DRED = 'light' }
if ($Safe) {
    $settings.ORLA_UNDER_WIDE = '0'; $settings.ORLA_LAND_ECHO = '0'
} else {
    $settings.ORLA_THIN = '1'; $settings.ORLA_JOIN_PARTS = '8'; $settings.ORLA_UPLOAD_AHEAD = '1'
}
if ($RayTracing) { $settings.ORLA_BVH_BUILDER = '1' }
if ($PcQuality) {
    $settings.ORLA_TITLE_QUALITY = 'directionalShadowQuality=1,localShadowQuality=1,volumetricsQuality=2,volumetricsRaymarchQuality=0,waterQuality=2,decalQuality=1,computeScratchQuality=1'
    $settings.ORLA_SMALL_CULL = '1.35'; $settings.ORLA_LOD_SCALE = '0.85'
}
if ($Fsr3) {
    if ($Fsr4K -and $Fsr4K -ne $Fsr3) { Write-Host "-Fsr3 ${Fsr3} and -Fsr4K ${Fsr4K}: give one profile."; exit 1 }
    $Fsr4K = $Fsr3; $FsrVersion = '3'
}
if ($Dlss) {
    if ($Fsr4K -and $Fsr4K -ne $Dlss) { Write-Host "-Dlss ${Dlss} and -Fsr4K ${Fsr4K}: give one profile."; exit 1 }
    $Fsr4K = $Dlss
    $settings.ORLA_DLSS = '1'
} elseif ($DlssFrameGen) {
    if (-not $Fsr4K) { $Fsr4K = 'quality' }
    $settings.ORLA_DLSS = '1'
} else {
    $settings.ORLA_DLSS = '0'
}
if ($Fsr4K) { $settings.ORLA_FSR_4K = $Fsr4K.ToLowerInvariant(); $settings.ORLA_FSR_VERSION = $FsrVersion }
if ($DlssFrameGen) {
    $settings.ORLA_DLSS_FRAMEGEN = '1'
    $settings.ORLA_FSR_FRAMEGEN = '0'
    $settings.ORLA_DLSS_FG_MULT = $DlssFgMult
} else {
    $settings.ORLA_DLSS_FRAMEGEN = '0'
    if ($FrameGen) {
        if (-not $Fsr4K) { Write-Host "-FrameGen needs -Fsr3 or -Fsr4K: frame generation takes the PC upscaler's depth and motion vectors."; exit 1 }
        $settings.ORLA_FSR_FRAMEGEN = '1'
    }
}
if ($Borderless) { $settings.ORLA_BORDERLESS = '1' }
if ($SkipIntro) { $settings.ORLA_SKIP_BINK = 'intro' }
if ($DualSense) { $settings.ORLA_DUALSENSE = '1' }
if ($DualShock) { $settings.ORLA_DUALSHOCK = '1' }
if ($Fast -or $Cbv) {
    $settings.ORLA_PORT_GUARD = '1'; $settings.ORLA_PORT_JOURNAL = '1'
    $settings.ORLA_PORT_DESCRIPTORS = '1'; $settings.ORLA_PORT_CONSTANTS = '1'
    $settings.ORLA_CARD_BUFFERS_MIN_KB = '1024'; $settings.ORLA_UP_QUEUE = '1'
    $settings.ORLA_JOIN_BARRIERS = '1'; $settings.ORLA_WIDE_SPIN = '200'
    $settings.ORLA_THIN_THREADS = '12'; $settings.ORLA_PLACED_ORDER = '1'
    $settings.ORLA_GPU_ONLY = '1'; $settings.ORLA_ASYNC_ALIAS = '1'
    $settings.ORLA_PIPELINE_WAIT_MS = '5'; $settings.ORLA_PIPELINE_BOOK = '1'
    $settings.ORLA_DSTORAGE_PRIORITY = 'below'; $settings.ORLA_PICKED_WRITES = '2'
    $settings.ORLA_PRECISE_BARRIERS = '1'
    $settings.ORLA_TITLE_CBV_ALIGN = '256'; $settings.ORLA_TITLE_RING_PAGES = '64'
    $settings.ORLA_TITLE_PUMP_RETIRE = '1'
    # Its ring polled whether a list is issued or not, its lock tried for 1.5 ms at most, and once more a
    # frame on the main thread (play-20261128-212138 and 212351: no window with the queue stalled).
    $settings.ORLA_TITLE_PUMP_POLL = '1'; $settings.ORLA_TITLE_PUMP_WAIT_US = '1500'
    $settings.ORLA_TITLE_POLL_MID = '1'
    # The end of each submission on a thread of its own (play-20261128-214826 against the A/B turns of
    # 213945 in the same place, standing: 32.1 against 30.8 fps uncapped, the submitting thread 28.0 against 30.0 ms).
    $settings.ORLA_SEND_STAGE = '1'
    # The title's cache-flush list in the call of the lists around it (play-20261128-041402 against
    # 041610: 29.0 against 27.8 fps median, the submit thread 29-30 against 32-33 ms a frame).
    $settings.ORLA_TITLE_SUBMIT_MERGE = '1'
    # (With -SoftPages only: they came with the builds whose streaming was reworked, after 11:55.)
    if ($SoftPages) { $settings.ORLA_INDIRECT_BATCH_WIDE = '1'; $settings.ORLA_CLAMP_SCAN = '1'; $settings.ORLA_JOIN_SEND = '1' }
    if ($Build -eq 'diag') { $settings.ORLA_D3D12_DRED = 'faults' }
}
if ($Cbv) { $settings.ORLA_PORT_CBV = '1' }
if ($Stream) { $settings.ORLA_TITLE_STREAM_RING = '32'; $settings.ORLA_TITLE_TEX_JOB_CAPS = '2' }
# The streaming path: 11:55's unless -SoftPages (docs/streaming-paths.md).
if ($SoftPages) {
    $settings.ORLA_SOFT_PAGES = '1'
    # The title's scattered maps without a system call in its call, pages mapped when touched, and
    # DirectStorage writing into the pages themselves (play-20261128-212351: the longest call 31 ms
    # against 266 with TITLE_MAPS=1).
    $settings.ORLA_SOFT_TITLE_MAPS = '2'; $settings.ORLA_SOFT_WRITE_PAGES = '1'
}
if ($Memory) { $settings.ORLA_POOL_BLOCK_MB = '32'; $settings.ORLA_POOL_EVACUATE = '1' }
if ($GpuOpt) {
    $settings.ORLA_JOIN_BARRIERS_MORE = '1'; $settings.ORLA_JOIN_CLAMP_BARRIERS = '1'
    $settings.ORLA_TARGET_BARRIERS = '1'; $settings.ORLA_CARD_BUFFERS_MIN_KB = '256'
    $settings.ORLA_LEGACY_MUL = 'data'; $settings.ORLA_SUBMIT_PREP = 'full'
    $settings.ORLA_PORT_CBV = '1'; $settings.ORLA_WINDOWS_BAR_MB = '1024'
    $settings.ORLA_SHADER_OPT = '255'; $settings.ORLA_FAST_MATH = '1'
    $settings.ORLA_NATIVE_FP16 = '1'; $settings.ORLA_MESH_SPLIT = '0'
    $settings.ORLA_JOIN_BORROW = '1'
    $settings.ORLA_POOL_BLOCK_MB = '16'; $settings.ORLA_RIPE_BLOCKS = '4'
    $settings.ORLA_RECOMP = '2'
    if (-not $RayTracing) { $settings.ORLA_RT_PRESET = 'nort' }
}
if ($Nvidia) {
    $settings.ORLA_NVIDIA = '1'; $settings.ORLA_MESH_SPLIT = '1'
    $settings.ORLA_PORT_CBV = '0'; $settings.ORLA_PORT_CONSTANTS = '0'
    $settings.ORLA_SUBMIT_PREP = '0'
    $settings.ORLA_RELAY_COPY = '0'
    $settings.ORLA_TITLE_CBV_ALIGN = 'all'; $settings.ORLA_TITLE_RING_PAGES = '96'
    $settings.ORLA_CARD_BUFFERS_MIN_KB = '64'
    $settings.ORLA_CARD_BUFFERS_MB = '1536'; $settings.ORLA_CARD_WINDOWS_MB = '0'
    $settings.ORLA_RIPE_BLOCKS = '0'; $settings.ORLA_SYNC_FINE = '1'
    $settings.ORLA_WC_NO_BACK = '1'; $settings.ORLA_WC_NO_BACK_MIN_KB = '1024'
    $settings.ORLA_NONCOHERENT_NO_BACK = '1'
    $settings.ORLA_LEAVE_OUT = '02384a60fda6f2d0,731a39171b568298'
    $settings.ORLA_FRAMEGEN_VERSION = '3'
} else {
    $settings.ORLA_NVIDIA = '0'
}
if ($Log) {
    $name = 'play-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + $(if ($Cbv) { '-cbv' } elseif ($Fast) { '-fast' } else { '' }) + $(if ($SoftPages) { '-softpages' } else { '' }) + '.log'
    # Older engines use this file directly; Orla records every run under runs/<time>-<pid>.
    $settings.ORLA_LOG_FILE = Join-Path $profileDir "logs\$name"
}
if ($StreamLog) {
    $dir = Join-Path $profileDir 'logs'
    New-Item -ItemType Directory -Force $dir | Out-Null
    $settings.ORLA_DSTORAGE_LOG = Join-Path $dir ('stream-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.log')
    Write-Host "Streaming log: $($settings.ORLA_DSTORAGE_LOG)"
}
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }
$priorProfile = $env:ORLA_HOME
if ($profileOverride) { $settings.ORLA_HOME = $profileDir }

if (-not $Engine) { $Engine = $env:ORLA_ENGINE }
if (-not $Engine) {
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot '..\target' }
    $Engine = Join-Path $targetDir "$Build\Orla.exe"
    $previous = Join-Path $targetDir "$Build\orla.exe"
    if (-not (Test-Path -LiteralPath $Engine) -and (Test-Path -LiteralPath $previous)) { $Engine = $previous }
}
if (-not (Test-Path -LiteralPath $Engine -PathType Leaf)) { Write-Host "No $Engine. Build Orla or pass -Engine."; exit 1 }
$Engine = (Resolve-Path -LiteralPath $Engine).Path
Write-Host "Orla engine: $Engine"
if (-not $Warm -and -not $Shaders) {
    if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { Write-Host "No $Exe."; exit 1 }
    $Exe = (Resolve-Path -LiteralPath $Exe).Path
}
# (Other settings left over in this window go; where your files are stays.)
$paths = 'ORLA_CONFIG', 'ORLA_GAME_DIR', 'ORLA_CACHE_DIR', 'ORLA_DATA_DIR', 'ORLA_FIDELITYFX_DIR', 'ORLA_STREAMLINE_DIR', 'ORLA_D3D12_ADAPTER'
$inherited = @(Get-ChildItem Env:ORLA_* | Where-Object { $_.Name -notin $paths })
foreach ($entry in $inherited) { Remove-Item "Env:$($entry.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
# The FidelityFX DLLs (FSR 3.1 upscaler, frame generation): bin\fidelityfx-2.4.0
# in this repository when nothing else names their folder (ORLA_FIDELITYFX_DIR,
# or orla.toml's [paths].fidelityfx_dir, which this leaves alone).
$ffx = Join-Path $PSScriptRoot '..\bin\fidelityfx-2.4.0'
$config = if ($env:ORLA_CONFIG) { $env:ORLA_CONFIG } else { Join-Path $PSScriptRoot '..\orla.toml' }
$ffxNamed = (Test-Path $config) -and (Select-String -Path $config -Pattern '^\s*fidelityfx_dir\s*=' -Quiet)
if (-not $env:ORLA_FIDELITYFX_DIR -and -not $ffxNamed -and (Test-Path $ffx)) {
    $env:ORLA_FIDELITYFX_DIR = (Resolve-Path $ffx).Path
}
# The NVIDIA Streamline DLLs (DLSS Super Resolution, DLSS Frame Generation + Reflex): bin\streamline
$sl = Join-Path $PSScriptRoot '..\bin\streamline'
$slNamed = (Test-Path $config) -and (Select-String -Path $config -Pattern '^\s*streamline_dir\s*=' -Quiet)
if (-not $env:ORLA_STREAMLINE_DIR -and -not $slNamed -and (Test-Path $sl)) {
    $env:ORLA_STREAMLINE_DIR = (Resolve-Path $sl).Path
}
$discarded = $inherited | Where-Object {
    $_.Name -notin $More.Keys -and -not $_.Value.Equals([Environment]::GetEnvironmentVariable($_.Name))
} | Sort-Object Name
if ($discarded) {
    Write-Host "Discarded inherited values for $($discarded.Name -join ', '). Use -More to pass them explicitly."
}
Push-Location (Join-Path $PSScriptRoot '..')   # orla.toml is looked for here
try {
    $jobsArg = @(if ($Jobs -gt 0) { '--jobs', "$Jobs" })
    if ($Shaders) {
        $engineArgs = @('shaders') + $jobsArg
    } elseif ($WarmAll) {
        $engineArgs = @('warm') + $jobsArg
    } elseif ($Warm) {
        $engineArgs = @('warm', '--used') + $jobsArg
    } else {
        $consoleArg = @(if ($Console) { '--console', $Console })
        $engineArgs = @('run', $Exe, '--execute') + $consoleArg
    }
    if ($Log) {
        $started = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        $quoted = @($engineArgs | ForEach-Object { '"' + $_ + '"' })
        $process = Start-Process -FilePath $Engine -ArgumentList $quoted -NoNewWindow -PassThru -Wait
        $code = $process.ExitCode
        $runDir = Get-ChildItem -LiteralPath (Join-Path $profileDir 'runs') -Directory -Filter "*-$($process.Id)" -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^(\d+)-\d+$' -and [long]$Matches[1] -ge $started } |
            Sort-Object Name -Descending | Select-Object -First 1
        $logPath = $settings.ORLA_LOG_FILE
        if ($runDir -and (Test-Path -LiteralPath (Join-Path $runDir.FullName 'runtime.log'))) { $logPath = Join-Path $runDir.FullName 'runtime.log' }
        if (Test-Path -LiteralPath $logPath) {
            Write-Host "Log: $logPath"
            if ($RunLogPath) { $RunLogPath.Value = $logPath }
        } else { Write-Warning "The engine did not create a log for PID $($process.Id)." }
    } else {
        & $Engine @engineArgs
        $code = $LASTEXITCODE
    }
    if (-not $Warm -and -not $Shaders) {
        # How the process ended, in the log too: an abort or failed allocation (0xC0000409), a stack
        # overflow (0xC00000FD), an access violation (0xC0000005), Ctrl+C or the console closed
        # (0xC000013A), the device lost (0x887A0005), ended from outside, e.g. Task Manager (1).
        if ($null -ne $code) {
            $hex = '0x{0:X8}' -f $code
            $how = switch ($hex) {
                '0x00000000' { 'ended normally' }
                '0xC0000409' { 'a fast fail: an abort (Rust: a failed allocation or a panic while panicking), or the C runtime''s' }
                '0xC00000FD' { 'a stack overflow' }
                '0xC0000005' { 'an access violation' }
                '0xC000013A' { 'Ctrl+C or the console window closed' }
                '0x887A0005' { 'the host GPU device was lost' }
                '0x00000001' { 'ended from outside (Task Manager and the like) or an error' }
                default { 'see the log''s last lines' }
            }
            $line = "Orla engine exited with $hex ($how); it was $Engine"
            Write-Host $line
            if ($Log -and (Test-Path -LiteralPath $logPath)) {
                $stamp = (Get-Date).ToString('HH:mm:ss.fff')
                Add-Content -LiteralPath $logPath -Value "$stamp INFO  [play] $line" -Encoding utf8
            }
        }
    }
} finally {
    Pop-Location
    # The settings go with the run: left in the window, a later engine started by hand
    # (a warm) took ORLA_LOG_FILE along and wrote over the run's log.
    foreach ($k in $settings.Keys) { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    if ($null -ne $priorProfile) { $env:ORLA_HOME = $priorProfile }
}
