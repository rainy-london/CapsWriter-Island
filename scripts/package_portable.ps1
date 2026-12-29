param(
    [string]$Version = "1.0.0",
    [string]$RuntimeDir = "dist\runtime",
    [string]$ExePath = "target\release\CapsWriter-Island.exe",
    [string]$OutDir = "dist\release"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $ExePath)) {
    throw "Release binary not found: $ExePath. Run cargo build --release first."
}
if (-not (Test-Path (Join-Path $RuntimeDir "onnxruntime.dll"))) {
    throw "Runtime directory missing onnxruntime.dll: $RuntimeDir"
}

$pkgName = "CapsWriter-Island-v$Version-windows-x64"
$stageDir = Join-Path $OutDir $pkgName
if (Test-Path $stageDir) {
    Remove-Item -Recurse -Force $stageDir
}
New-Item -ItemType Directory -Force -Path (Join-Path $stageDir "runtime") | Out-Null

Copy-Item -Force $ExePath (Join-Path $stageDir "CapsWriter-Island.exe")
Copy-Item -Force "config.example.json" (Join-Path $stageDir "config.example.json")
Copy-Item -Force "README.md" (Join-Path $stageDir "README.md")
if (Test-Path "README.zh-CN.md") {
    Copy-Item -Force "README.zh-CN.md" (Join-Path $stageDir "README.zh-CN.md")
}
Copy-Item -Force "LICENSE" (Join-Path $stageDir "LICENSE")
Copy-Item -Force (Join-Path $RuntimeDir "*.dll") (Join-Path $stageDir "runtime")

$zipPath = Join-Path $OutDir "$pkgName.zip"
if (Test-Path $zipPath) {
    Remove-Item -Force $zipPath
}
Compress-Archive -Path "$stageDir\*" -DestinationPath $zipPath -CompressionLevel Optimal
Remove-Item -Recurse -Force $stageDir

$hash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLower()
"$hash  $pkgName.zip" | Out-File -FilePath "$zipPath.sha256" -Encoding ascii -NoNewline

$sizeMB = [math]::Round((Get-Item $zipPath).Length / 1MB, 2)
Write-Host "Packaged portable ZIP: $zipPath ($sizeMB MB)"
Write-Host "SHA-256: $hash"
