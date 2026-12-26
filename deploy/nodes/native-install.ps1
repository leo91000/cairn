# Installs or repairs a Cairn node on a trusted Windows computer. Agents on it
# run as administrators (docs/NATIVE-WINDOWS.md). Run it in an elevated
# PowerShell with the command from Machines.
param([Parameter(Mandatory = $true)][string]$Manager)

& {
    param([string]$Manager)
    $ErrorActionPreference = 'Stop'
    # Windows PowerShell spends most of a download drawing its progress.
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $service = 'CairnNode'
    $account = "NT SERVICE\$service"
    $administrators = 'S-1-5-32-544'
    $system = 'S-1-5-18'
    $root = Join-Path $env:ProgramData 'Cairn'
    $protocol = 1

    function Invoke-Native([string]$Program, [string[]]$Arguments) {
        # A warning on standard error is not a failure; the exit code decides.
        $ErrorActionPreference = 'Continue'
        $output = & $Program @Arguments 2>&1
        if ($LASTEXITCODE -ne 0) { throw "$Program failed ($LASTEXITCODE): $output" }
    }

    $identity = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Open PowerShell with "Run as administrator", then run the command again.'
    }
    if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
        throw 'Cairn needs a 64-bit PowerShell on an x86-64 computer.'
    }
    if ([Environment]::OSVersion.Version.Build -lt 17763) {
        throw 'Cairn needs Windows 10 version 1809, Windows Server 2019, or later.'
    }
    if (([IO.DriveInfo]$root).DriveFormat -ne 'NTFS') {
        throw 'Cairn needs an NTFS system drive.'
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
    Invoke-Native icacls.exe @($root, '/setowner', "*$administrators", '/q')
    Invoke-Native icacls.exe @($root, '/inheritance:r', '/grant:r', "*${administrators}:(OI)(CI)F", "*${system}:(OI)(CI)F", '/q')
    if ($created -and (Get-ChildItem -LiteralPath $root -Force)) {
        throw "Another program wrote to $root. Remove it, then run the command again."
    }

    $request = @{ os = 'windows'; nativeHostProtocol = $protocol }
    $headers = @{}
    $code = ''
    $enrolled = Join-Path $root 'data\node\identity.json'
    if (Test-Path -LiteralPath $enrolled) {
        $headers['Authorization'] = 'Bearer ' + (Get-Content -LiteralPath $enrolled -Raw | ConvertFrom-Json).token
    } else {
        $secret = Read-Host 'Machine enrollment code' -AsSecureString
        $code = [Net.NetworkCredential]::new('', $secret).Password.Trim()
        if ($code -notmatch '^[A-Za-z0-9_-]{43}$') { throw 'Invalid enrollment code.' }
        $request['code'] = $code
    }

    $post = @{
        Method          = 'Post'
        Headers         = $headers
        ContentType     = 'application/json'
        Body            = ($request | ConvertTo-Json -Compress)
        UseBasicParsing = $true
    }
    $release = Invoke-RestMethod @post -Uri "$Manager/internal/nodes/native-release"
    if ($release.os -ne 'windows' -or $release.nativeHostProtocol -ne $protocol -or $release.sha256 -notmatch '^[0-9a-f]{64}$') {
        throw 'The manager returned an unknown release. Copy a fresh command from Machines.'
    }

    $directory = Join-Path $root 'service'
    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    $binary = Join-Path $directory 'cairn.exe'
    $download = Join-Path $directory 'cairn.download.exe'
    Invoke-WebRequest @post -Uri "$Manager/internal/nodes/native-binary" -OutFile $download
    if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $release.sha256) {
        Remove-Item -LiteralPath $download
        throw 'The downloaded Cairn service has another checksum. Run the command again.'
    }

    $existing = Get-Service -Name $service -ErrorAction SilentlyContinue
    $active = $existing -and $existing.Status -eq 'Running'
    try {
        if ($existing) {
            # Windows restarts a failed service after a delay, also one that is
            # stopped now, and that service would repair the same files.
            Set-Service -Name $service -StartupType Disabled
            Stop-Service -Name $service
        }
        Move-Item -LiteralPath $download -Destination $binary -Force

        $code | & $binary node-service install $Manager $root
        if ($LASTEXITCODE -ne 0) { throw 'Cairn was not installed. Correct the problem above, then run the command again.' }
    } catch {
        # A repair that failed must not leave a working node stopped.
        if ($existing) { Set-Service -Name $service -StartupType Automatic -ErrorAction Continue }
        if ($active) { Start-Service -Name $service -ErrorAction Continue }
        throw
    }

    if ($existing) { Set-Service -Name $service -StartupType Automatic }

    # Projects and their dependencies often exceed the historical path limit.
    Set-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' -Name LongPathsEnabled -Value 1 -Type DWord

    if (-not $existing) {
        $run = '"{0}" node-service run "{1}"' -f $binary, $root
        New-Service -Name $service -DisplayName 'Cairn node' -BinaryPathName $run -StartupType Automatic `
            -Description 'Runs the coding agents that a Cairn installation places on this computer.' | Out-Null
    }
    # Windows manages the password of this account, which only this service uses.
    Invoke-Native sc.exe @('config', $service, 'obj=', $account)
    Invoke-Native sc.exe @('sidtype', $service, 'unrestricted')
    Invoke-Native sc.exe @('failure', $service, 'reset=', '86400', 'actions=', 'restart/5000/restart/30000/restart/60000')
    Invoke-Native sc.exe @('failureflag', $service, '1')
    $member = [Security.Principal.NTAccount]::new($account).Translate([Security.Principal.SecurityIdentifier])
    if (-not (Get-LocalGroupMember -SID $administrators -ErrorAction SilentlyContinue | Where-Object { $_.SID -eq $member })) {
        try {
            Add-LocalGroupMember -SID $administrators -Member $account
        } catch [Microsoft.PowerShell.Commands.MemberExistsException] {
            # Listing members fails when the group holds a deleted account.
        }
    }
    Start-Service -Name $service

    Write-Host 'Cairn is installed. Return to Machines, confirm administrator access for this computer, then choose its people and agents.'
    Write-Host "Diagnostics: $(Join-Path $root 'logs\node.log')"
} -Manager $Manager.TrimEnd('/')
