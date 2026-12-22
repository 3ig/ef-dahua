# Builds a folder with the program and FFmpeg, and packs it as a zip file.
# People install from it, and installed copies update themselves from it.
# FFMPEG_DIR names a folder with FFmpeg's bin, include and lib.
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$target = ((rustc -vV) -match '^host: ') -replace '^host: '
$app = "dist\ef-dahua"

# crt-static: not every computer has the Visual C++ runtime, so it goes into the program.
$env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$PWD=. --remap-path-prefix=$HOME=~"
cargo build --release --locked -p dh-app --target-dir target\bundle
if (Test-Path $app) { Remove-Item -Recurse $app }
New-Item -ItemType Directory -Force $app | Out-Null
Copy-Item target\bundle\release\dh-app.exe "$app\ef-dahua.exe"
foreach ($library in "avcodec", "avformat", "avutil", "swscale", "swresample") {
    Copy-Item "$env:FFMPEG_DIR\bin\$library-*.dll" $app
}
Copy-Item LICENSE "$app\LICENSE.txt"
python packaging\notices.py "$app\THIRD-PARTY.txt"
# Tells the app that it may replace the files of this folder.
"ef-dahua $version" | Out-File -Encoding utf8 "$app\ef-dahua-release.txt"
# This computer has the runtime, so starting the program would not show that it needs it.
$program = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$PWD\$app\ef-dahua.exe"))
if ($program -match "(vcruntime|msvcp)\d+\w*\.dll") { throw "The program needs $($Matches[0])" }
# Windows shows its own icon for a program without one, so count those inside.
$shell = Add-Type -PassThru -Name Shell -Namespace Native -MemberDefinition '[DllImport("shell32.dll", CharSet = CharSet.Unicode)] public static extern uint ExtractIconEx(string file, int index, IntPtr large, IntPtr small, uint count);'
if ($shell::ExtractIconEx("$PWD\$app\ef-dahua.exe", -1, [IntPtr]::Zero, [IntPtr]::Zero, 0) -lt 1) { throw "The program has no icon" }
# Fails here rather than at a user's computer if a library is missing.
$run = Start-Process "$app\ef-dahua.exe" --version -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "The program does not start: $($run.ExitCode)" }
$zip = "dist\ef-dahua-$version-$target.zip"
if (Test-Path $zip) { Remove-Item $zip }
tar.exe -a -c -f $zip -C dist ef-dahua
Write-Output $zip
