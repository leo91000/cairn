# Adds a Windows computer without a manager address, certificate or incoming
# port, like bootstrap.sh on Linux. Beacon introduces the node to its manager;
# encryption always ends on the manager certificate pinned by the command.
param(
    [Parameter(Mandatory = $true)][string]$Installation,
    [Parameter(Mandatory = $true)][string]$Pin
)

& {
    param([string]$Installation, [string]$Pin)
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $beacon = __CAIRN_BEACON_ORIGIN__
    $sha256 = '__CAIRN_GATEWAY_SHA256__'
    $gateway = 'http://127.0.0.1:4319'
    $administrators = 'S-1-5-32-544'
    $system = 'S-1-5-18'
    $root = Join-Path $env:ProgramData 'Cairn'

    function Invoke-Native([string]$Program, [string[]]$Arguments) {
        # A warning on standard error is not a failure; the exit code decides.
        $ErrorActionPreference = 'Continue'
        $output = & $Program @Arguments 2>&1
        if ($LASTEXITCODE -ne 0) { throw "$Program failed ($LASTEXITCODE): $output" }
        $output
    }

    $identity = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Open PowerShell with "Run as administrator", then run the command again.'
    }
    if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
        throw 'Cairn needs a 64-bit PowerShell on an x86-64 computer.'
    }

    # Any user can create this directory first, so its owner has to be checked.
    $created = -not (Test-Path -LiteralPath $root)
    if ($created) {
        New-Item -ItemType Directory -Path $root | Out-Null
    } else {
        # The owner of a link could later redirect it to other programs.
        if ((Get-Item -LiteralPath $root -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "$root is a link. Remove it, then run the command again."
        }
        $owner = (Get-Acl -LiteralPath $root).GetOwner([Security.Principal.SecurityIdentifier]).Value
        if ($owner -ne $administrators -and $owner -ne $system) {
            throw "$root belongs to another account. Check its content and remove it, then run the command again."
        }
    }
    Invoke-Native icacls.exe @($root, '/setowner', "*$administrators", '/q') | Out-Null
    Invoke-Native icacls.exe @($root, '/inheritance:r', '/grant:r', "*${administrators}:(OI)(CI)F", "*${system}:(OI)(CI)F", '/q') | Out-Null
    if ($created -and (Get-ChildItem -LiteralPath $root -Force)) {
        throw "Another program wrote to $root. Remove it, then run the command again."
    }

    $directory = Join-Path $root 'gateway'
    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    $program = Join-Path $directory 'cairn-node-gateway.exe'
    $download = Join-Path $directory 'gateway.download.exe'
    Invoke-WebRequest -UseBasicParsing -Uri "$beacon/install/node-gateway.exe" -OutFile $download
    if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $sha256) {
        Remove-Item -LiteralPath $download
        throw 'The node gateway has another checksum. Copy a fresh command from Cairn and retry.'
    }
    $previous = $env:CAIRN_GATEWAY_ROOT
    $env:CAIRN_GATEWAY_ROOT = $directory
    $running = $null
    # The service runs the gateway of an installed node.
    $service = Get-Service -Name CairnNode -ErrorAction SilentlyContinue
    $active = $service -and $service.Status -eq 'Running'
    try {
        if ($service) {
            # Windows would restart a failed service, which needs the same port.
            Set-Service -Name CairnNode -StartupType Disabled
            Stop-Service -Name CairnNode
        }
        Move-Item -LiteralPath $download -Destination $program -Force
        Invoke-Native $program @('configure', $beacon, $Installation, $Pin) | Out-Null
        $running = Start-Process -FilePath $program -ArgumentList 'run' -WindowStyle Hidden -PassThru

        # Downloading the installer is also the end-to-end check to the manager.
        $installer = $null
        for ($attempt = 0; $attempt -lt 30 -and -not $installer; $attempt++) {
            Start-Sleep -Seconds 1
            if ($running.HasExited) { throw 'The node gateway stopped. Check that no other program uses port 4319.' }
            try {
                $installer = Invoke-RestMethod -UseBasicParsing -TimeoutSec 15 -Uri "$gateway/internal/nodes/native-install.ps1"
            } catch {
                $reason = $_.Exception.Message
            }
        }
        if (-not $installer) { throw "Cannot reach the installation. $reason" }
        & ([scriptblock]::Create($installer)) $gateway
    } finally {
        $env:CAIRN_GATEWAY_ROOT = $previous
        # The service retries its own gateway until this one frees the port.
        if ($running -and -not $running.HasExited) { Stop-Process -Id $running.Id -Force }
        # A repair that failed must not leave a working node stopped.
        if ($service) { Set-Service -Name CairnNode -StartupType Automatic -ErrorAction Continue }
        if ($active) { Start-Service -Name CairnNode -ErrorAction Continue }
    }
} -Installation $Installation -Pin $Pin
