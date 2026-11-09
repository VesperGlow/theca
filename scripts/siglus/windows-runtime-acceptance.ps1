param(
  [Parameter(Mandatory = $true)][string]$Url,
  [string]$BrowserPath = "",
  [string]$Username = "",
  [string]$Password = "",
  [ValidateRange(1, 10)][int]$Runs = 5,
  [ValidateRange(320, 7680)][int]$Width = 1280,
  [ValidateRange(240, 4320)][int]$Height = 720,
  [switch]$Software,
  [switch]$CacheOff,
  [switch]$DeployedAssets
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "../..")).Path
$e2e = Join-Path $root "tests/e2e"
$runner = Join-Path $e2e "node_modules/.bin/playwright.cmd"
if (-not (Test-Path $runner)) {
  throw "未找到 Playwright。请先在 tests/e2e 执行 npm ci。"
}
if (-not $BrowserPath) {
  $edgeCandidates = @(
    "${env:ProgramFiles(x86)}/Microsoft/Edge/Application/msedge.exe",
    "$env:ProgramFiles/Microsoft/Edge/Application/msedge.exe",
    "$env:LOCALAPPDATA/Microsoft/Edge/Application/msedge.exe"
  )
  $BrowserPath = $edgeCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $BrowserPath -or -not (Test-Path $BrowserPath)) {
  throw "未找到 Microsoft Edge，请用 -BrowserPath 指定 msedge.exe。"
}
# Restore the caller's environment even if the test fails. No installed Edge
# profile, official game saves or production files are modified.
$settings = @{
  SIGLUS_REAL_GAME_URL = $Url
  E2E_BROWSER = "chromium"
  PLAYWRIGHT_EXECUTABLE_PATH = $BrowserPath
  SIGLUS_USERNAME = $Username
  SIGLUS_PASSWORD = $Password
  SIGLUS_WINDOWS_SOFTWARE = $(if ($Software) { "1" } else { "" })
  SIGLUS_ACCEPTANCE_CACHE_OFF = $(if ($CacheOff) { "1" } else { "" })
  SIGLUS_LOCAL_ASSETS = $(if ($DeployedAssets) { "" } else { "1" })
  SIGLUS_BENCHMARK_COMPARE = "1"
  SIGLUS_BENCHMARK_RUNS = "$Runs"
  SIGLUS_VIEWPORT_WIDTH = "$Width"
  SIGLUS_VIEWPORT_HEIGHT = "$Height"
  SIGLUS_EXPECT_RUNTIME_ONLY = "1"
  SIGLUS_WINDOWS_ACCEPTANCE = "1"
}
$previous = @{}
foreach ($name in $settings.Keys) {
  $previous[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
  [Environment]::SetEnvironmentVariable($name, $settings[$name], "Process")
}
$exitCode = 0
Push-Location $e2e
try {
  & $runner test siglus-windows-acceptance.spec.ts --project=chromium --workers=1 --headed
  $exitCode = $LASTEXITCODE
} finally {
  Pop-Location
  foreach ($name in $previous.Keys) { [Environment]::SetEnvironmentVariable($name, $previous[$name], "Process") }
}
if ($exitCode -ne 0) { exit $exitCode }
Write-Host "Edge 对照完成。截图、各次原始数据及 siglus-performance-summary.json 位于 tests/e2e/test-results。"
Write-Host "默认仅在测试浏览器内加载本检出资源，并隔离云存档。冷/热指资源缓存；测试响应替换会关闭浏览器 HTTP 缓存。"
