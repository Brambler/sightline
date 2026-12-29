# Makes the key for the list of approved add-ons, or signs a list
# (docs/addon-list.md). Asks for the passphrase without showing it and hands
# it to the program on its standard input: never on a command line, never in
# a file.
#
#   sign.ps1 new-key <new key file>
#   sign.ps1 public <key file>
#   sign.ps1 sign <key file> <list.json> <packages> <signed before | first> <new file>
param(
    [Parameter(Mandatory)][ValidateSet('new-key', 'public', 'sign')][string]$What,
    [Parameter(ValueFromRemainingArguments)][string[]]$Rest
)
$ErrorActionPreference = 'Stop'

function Read-Passphrase([string]$Words) {
    $s = Read-Host -Prompt $Words -AsSecureString
    [System.Net.NetworkCredential]::new('', $s).Password
}

# Built first, so that nothing of cargo's is mixed with the question.
$root = Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')
$manifest = Join-Path $root 'Cargo.toml'
$built = cargo build --locked --release --manifest-path $manifest -p sightline-addons --bin sign-addon-list --message-format json-render-diagnostics
if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
$program = $built | ForEach-Object { ($_ | ConvertFrom-Json).executable } | Where-Object { $_ } | Select-Object -Last 1

$OutputEncoding = [System.Text.UTF8Encoding]::new($false)
switch ($What) {
    'new-key' {
        $lines = @((Read-Passphrase 'New passphrase'), (Read-Passphrase 'Once more'))
        $lines | & $program new-key @Rest
    }
    'public' { & $program public @Rest }
    'sign' { Read-Passphrase 'Passphrase' | & $program sign @Rest }
}
exit $LASTEXITCODE
