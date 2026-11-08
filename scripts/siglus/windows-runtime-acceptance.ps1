param(
  [Parameter(Mandatory = $true)][string]$Url,
  [string]$BrowserPath = "",
  [string]$Username = "",
  [string]$Password = "",
  [switch]$Software,
  [switch]$CacheOff
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "../..")).Path
$e2e = Join-Path $root "tests/e2e"
$runner = Join-Path $e2e "node_modules/.bin/playwright.cmd"
if (-not (Test-Path $runner)) {
  throw "未找到 Playwright。请先在 tests/e2e 执行 npm ci。"
}

$env:SIGLUS_REAL_GAME_URL = $Url
$env:E2E_BROWSER = "chromium"
if ($BrowserPath) { $env:PLAYWRIGHT_EXECUTABLE_PATH = $BrowserPath }
if ($Username) { $env:SIGLUS_USERNAME = $Username }
if ($Password) { $env:SIGLUS_PASSWORD = $Password }
if ($Software) { $env:SIGLUS_WINDOWS_SOFTWARE = "1" }
$env:SIGLUS_WINDOWS_ACCEPTANCE = "1"
$spec = Join-Path $e2e "siglus-windows-acceptance.spec.ts"
$args = @("test", $spec, "--project=chromium", "--workers=1")
if ($CacheOff) { $env:SIGLUS_ACCEPTANCE_CACHE_OFF = "1" }
Push-Location $e2e
try {
  & $runner @args
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
  Pop-Location
}
Write-Host "验收完成。截图和 diagnostics JSON 位于 tests/e2e/test-results。"
