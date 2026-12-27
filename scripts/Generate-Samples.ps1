<#
.SYNOPSIS
    On-site: author the .PcbLib / .SchLib sample libraries with a real Altium.

.DESCRIPTION
    Launches Altium with the GenerateSamples DelphiScript via the RunScript CLI, which
    authors reference libraries into the bridge directory; this wrapper then copies the
    saved libraries into scripts\samples\ for committing. These samples are the ground
    truth for the Rust reader / round-trip tests.

    The RunScript launch + file-based bridge are adapted from coffeenmusic/altium-mcp
    (MIT) — https://github.com/coffeenmusic/altium-mcp

    On-site only: needs Altium Designer installed (developed against AD24). Never CI.

.PARAMETER AltiumExe
    Path to X2.EXE. Read from the repo-root .env.local (ALTIUM_EXE) when omitted.

.PARAMETER TimeoutSeconds
    How long to wait for Altium to finish authoring (default 300).

.PARAMETER KeepAltiumOpen
    By default Altium is closed once authoring completes; pass this to leave it running.

.PARAMETER Extended
    Generate the mechanical-layer and symbol boundary cases under
    scripts\samples\extended, leaving the original pair unchanged.

.EXAMPLE
    .\Generate-Samples.ps1
#>
param(
    [string]$AltiumExe,
    [int]$TimeoutSeconds = 300,
    [switch]$KeepAltiumOpen,
    [switch]$Extended
)

$ErrorActionPreference = 'Stop'

$BridgeDir    = 'C:\Users\Public\altium_designer_mcp\samples'
$ScriptDir    = Split-Path -Parent $MyInvocation.MyCommand.Path
$PrjScr       = Join-Path $ScriptDir 'altium\generate\GenerateSamples.PrjScr'
$SamplesDir   = Join-Path $ScriptDir 'samples'
$EntryPoint = 'Run'
if ($Extended) {
    $BridgeDir = Join-Path $BridgeDir 'extended'
    $SamplesDir = Join-Path $SamplesDir 'extended'
    $EntryPoint = 'RunExtended'
}
$ResponseFile = Join-Path $BridgeDir 'generate_response.json'
$Outputs = @('footprints.PcbLib', 'symbols.SchLib')
if (Get-Process X2 -ErrorAction SilentlyContinue) {
    throw 'Close your existing Altium session before generating samples.'
}

if (-not (Test-Path $PrjScr)) { throw "Generate project not found: $PrjScr" }

# Resolve X2.EXE from .env.local at the repo root (no auto-discovery — multiple
# Altium versions may be installed).
. (Join-Path $ScriptDir 'Resolve-AltiumExe.ps1')
$AltiumExe = Resolve-AltiumExe -Override $AltiumExe -EnvFile (Join-Path (Split-Path -Parent $ScriptDir) '.env.local')
Write-Host "Altium : $AltiumExe"

# Fresh bridge dir; clear any stale response.
New-Item -ItemType Directory -Force -Path $BridgeDir | Out-Null
if (Test-Path $ResponseFile) { Remove-Item $ResponseFile -Force }
# Clear stale libraries first: Windows is case-insensitive, so saving 'symbols.SchLib'
# over an existing 'SYMBOLS.SchLib' keeps the OLD casing. Removing them lets the
# DelphiScript's lowercase filenames take effect.
foreach ($name in $Outputs) {
    $old = Join-Path $BridgeDir $name
    if (Test-Path -LiteralPath $old -PathType Leaf) { Remove-Item -LiteralPath $old -Force }
}

# Deterministic 2x2 24-bit BMP (70 bytes) for the EMBIMGSYM embedded-image symbol:
# the DelphiScript's AddImageEmbedded points Altium at this file so the saved
# SchLib carries real image bytes in its /Storage stream. A byte-identical copy
# is committed at scripts\samples\embed.bmp for the read tests to compare against.
$EmbedBmp = Join-Path $BridgeDir 'embed.bmp'
[byte[]]$bmpBytes = @(
    0x42, 0x4D, 0x46, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x36, 0x00, 0x00, 0x00, # 'BM', size 70, pixel offset 54
    0x28, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, # info header 40, 2x2, 1 plane
    0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x13, 0x0B, 0x00, 0x00, # 24 bpp, no compression, size-image 0 (BI_RGB; matches Altium's own normalisation)
    0x13, 0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,             # 2835 ppm, 0 palette colours
    0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0x00, 0x00,                                     # bottom row: red, green + pad
    0xFF, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00                                      # top row: blue, white + pad
)
[System.IO.File]::WriteAllBytes($EmbedBmp, $bmpBytes)
if ($Extended) {
    # Swap the first red and blue channels so the two payloads differ.
    $bmpBytes[54] = 255
    $bmpBytes[56] = 0
    [System.IO.File]::WriteAllBytes((Join-Path $BridgeDir 'other.bmp'), $bmpBytes)
} else {
    # The original EMBSTEP footprint embeds this minimal STEP model.
    $MinStep = Join-Path $BridgeDir 'minimal.step'
    @'
ISO-10303-21;
HEADER;
FILE_DESCRIPTION((''),'2;1');
FILE_NAME('minimal.step','2026-07-11T00:00:00',(''),(''),'','','');
FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));
ENDSEC;
DATA;
#1=CARTESIAN_POINT('',(0.,0.,0.));
ENDSEC;
END-ISO-10303-21;
'@ | Set-Content -Path $MinStep -Encoding ASCII
}

Write-Host "Authoring sample libraries..."
# A direct launch keeps the pipe literal and gives us the process we own.
$argument = '-RScriptingSystem:RunScript(ProjectName="' + $PrjScr + '"|ProcName="GenerateSamples>' + $EntryPoint + '")'
$app = Start-Process -FilePath $AltiumExe -ArgumentList $argument -WindowStyle Hidden -PassThru
Write-Host "Altium process $($app.Id)"
try {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while (-not (Test-Path -LiteralPath $ResponseFile) -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
    }
    if (-not (Test-Path -LiteralPath $ResponseFile)) {
        throw "Timed out after $TimeoutSeconds s waiting for Altium. Check for a modal dialog."
    }
    $result = Get-Content -LiteralPath $ResponseFile -Raw | ConvertFrom-Json
    if ($result.status -ne 'ok') { throw "Altium generate script error: $($result.detail)" }

    # Require both files before replacing either golden.
    foreach ($name in $Outputs) {
        $path = Join-Path $BridgeDir $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) {
            throw "Altium did not produce $name."
        }
    }
    New-Item -ItemType Directory -Force -Path $SamplesDir | Out-Null
    foreach ($name in $Outputs) {
        Copy-Item -LiteralPath (Join-Path $BridgeDir $name) -Destination (Join-Path $SamplesDir $name) -Force
    }
    Write-Host "Sample libraries written to $SamplesDir." -ForegroundColor Green
}
finally {
    if (-not $KeepAltiumOpen -and -not $app.HasExited) {
        $app.Refresh()
        [void]$app.CloseMainWindow()
        if (-not $app.WaitForExit(15000)) {
            Write-Warning "Check Altium process $($app.Id) for a prompt."
        }
    }
}
if (-not $KeepAltiumOpen -and -not $app.HasExited) {
    throw "Altium process $($app.Id) did not close."
}
