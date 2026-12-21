# Builds a folder with the program and FFmpeg, and packs it as a zip file.
# People install from it, and installed copies update themselves from it.
# FFMPEG_DIR names a folder with FFmpeg's bin, include and lib.
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\..\.."
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$target = ((rustc -vV) -match '^host: ') -replace '^host: '
$app = "dist\ef-dahua"

$env:RUSTFLAGS = "--remap-path-prefix=$PWD=. --remap-path-prefix=$HOME=~"
cargo build --release --locked -p dh-app --target-dir target\bundle
if (Test-Path $app) { Remove-Item -Recurse $app }
New-Item -ItemType Directory -Force $app | Out-Null
Copy-Item target\bundle\release\dh-app.exe "$app\ef-dahua.exe"
foreach ($library in "avcodec", "avformat", "avutil", "swscale", "swresample") {
    Copy-Item "$env:FFMPEG_DIR\bin\$library-*.dll" $app
}
Copy-Item LICENSE "$app\LICENSE.txt"
python packaging\notices.py | Out-File -Encoding utf8 "$app\THIRD-PARTY.txt"
# Tells the app that it may replace the files of this folder.
"ef-dahua $version" | Out-File -Encoding utf8 "$app\ef-dahua-release.txt"
# Fails here rather than at a user's computer if a library is missing.
$run = Start-Process "$app\ef-dahua.exe" --version -Wait -PassThru
if ($run.ExitCode -ne 0) { throw "The program does not start: $($run.ExitCode)" }
$zip = "dist\ef-dahua-$version-$target.zip"
if (Test-Path $zip) { Remove-Item $zip }
tar.exe -a -c -f $zip -C dist ef-dahua
Write-Output $zip
