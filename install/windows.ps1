# Konklave for Windows: install, update or uninstall.
#
#   Install or update:
#     irm https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/windows.ps1 | iex
#
#   Uninstall:
#     & ([scriptblock]::Create((irm https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/windows.ps1))) --uninstall
#
# Runs without administrator rights on Windows PowerShell 5.1 and PowerShell 7.

# Everything is inside a block of its own, so that "iex" changes nothing in the user's window.
# Errors are thrown, because "exit" would close that window.
& {
    param([string]$Option = '')

    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # The progress display slows downloads down a lot in 5.1.

    # ---- Where things are -------------------------------------------------------

    $Repo = 'https://github.com/AmaneSwiss/konklave'

    $ProgramDir = Join-Path $env:APPDATA 'konklave'
    $Program = Join-Path $ProgramDir 'konklave.exe'

    # Settings, dialogs and images. Konklave itself uses the same rule.
    $DataDir = Join-Path $env:LOCALAPPDATA 'konklave'

    # Downloads go next to the program, so that replacing it is a single rename.
    $NewProgram = Join-Path $ProgramDir 'konklave.new.exe'
    $OldProgram = Join-Path $ProgramDir 'konklave.old.exe'
    $Checksums = Join-Path $ProgramDir 'SHA256SUMS'

    # ---- Helpers ----------------------------------------------------------------

    # Without a terminal the answer is no.
    function Confirm-Choice([string]$Question) {
        try { $answer = Read-Host "$Question [y/N]" } catch { return $false }
        return $answer -in 'y', 'yes'
    }

    # The PATH is read and written through the registry, so that entries like %USERPROFILE%\bin stay variables.
    function Get-UserPath {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
        $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        $key.Close()
        return $path -split ';' | Where-Object { $_ }
    }

    function Set-UserPath([string[]]$Entries) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        $key.SetValue('Path', ($Entries -join ';'), 'ExpandString')
        $key.Close()
        # Deletes a variable that does not exist. Windows then tells all programs about the new PATH.
        [Environment]::SetEnvironmentVariable('KONKLAVE_INSTALL', $null, 'User')
    }

    # ---- Install ----------------------------------------------------------------

    # From the registry, because an emulated PowerShell on ARM sees itself as AMD64.
    function Get-Architecture {
        $system = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
        $name = (Get-ItemProperty $system).PROCESSOR_ARCHITECTURE
        switch ($name) {
            'AMD64' { return 'amd64' }
            'ARM64' { return 'arm64' }
            default { throw "There is no build for $name." }
        }
    }

    # GitHub redirects "latest" to the page of the newest release. Its tag makes sure that program and
    # checksums come from the same release.
    function Get-LatestTag {
        $request = [Net.WebRequest]::Create("$Repo/releases/latest")
        $request.AllowAutoRedirect = $false
        $response = $request.GetResponse()
        $page = $response.Headers['Location']
        $response.Close()
        if ($page -notmatch '/releases/tag/([^/]+)$') { throw 'There is no release yet.' }
        return $Matches[1]
    }

    function Save-Release([string]$Tag, [string]$File) {
        New-Item -ItemType Directory -Force $ProgramDir | Out-Null
        Invoke-WebRequest -UseBasicParsing "$Repo/releases/download/$Tag/$File" -OutFile $NewProgram
        Invoke-WebRequest -UseBasicParsing "$Repo/releases/download/$Tag/SHA256SUMS" -OutFile $Checksums
    }

    function Test-Release([string]$File) {
        $line = Get-Content $Checksums | Where-Object { $_ -like "* $File" }
        $expected = "$line".Split(' ')[0]
        $actual = (Get-FileHash $NewProgram -Algorithm SHA256).Hash
        if (-not $expected -or $actual -ne $expected) {
            throw 'The checksum does not match. Nothing was installed.'
        }

        & $NewProgram --version | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'The program does not start here. Nothing was installed.' }
    }

    # A running program cannot be overwritten on Windows, but it can be renamed.
    function Enable-Release {
        if (Test-Path $OldProgram) {
            try { Remove-Item $OldProgram } catch { throw 'Konklave is still running. Stop it first, then try again.' }
        }
        if (Test-Path $Program) { Move-Item $Program $OldProgram }
        Move-Item $NewProgram $Program
        Remove-Item $OldProgram -ErrorAction SilentlyContinue
        Write-Host "Installed: $Program"
    }

    function Add-ToPath {
        $entries = @(Get-UserPath)
        if ($entries -notcontains $ProgramDir) { Set-UserPath ($entries + $ProgramDir) }

        # The window that is already open should know the command too.
        if (($env:Path -split ';') -notcontains $ProgramDir) { $env:Path = "$env:Path;$ProgramDir" }
    }

    function Install-Konklave {
        # Windows PowerShell 5.1 does not always offer TLS 1.2 by itself.
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

        $architecture = Get-Architecture
        $tag = Get-LatestTag
        $file = "konklave-windows-$architecture.exe"

        Write-Host "Downloading Konklave $tag ($architecture) ..."
        try {
            Save-Release $tag $file
            Test-Release $file
            Enable-Release
        } finally {
            Remove-Item $NewProgram, $Checksums -ErrorAction SilentlyContinue
        }
        Add-ToPath
        Write-Host 'Start it with: konklave C:\path\to\project'
    }

    # ---- Uninstall --------------------------------------------------------------

    # Windows cannot delete a running program, and deleting its data would break it.
    function Assert-Stopped {
        if (Get-Process konklave -ErrorAction SilentlyContinue) {
            throw 'Konklave is still running. Stop it first, then try again.'
        }
    }

    function Remove-FromPath {
        $entries = @(Get-UserPath)
        if ($entries -contains $ProgramDir) {
            Set-UserPath @($entries | Where-Object { $_ -ne $ProgramDir })
        }
        $env:Path = ($env:Path -split ';' | Where-Object { $_ -ne $ProgramDir }) -join ';'
    }

    function Remove-Program {
        if (-not (Test-Path $Program)) {
            Write-Host "The program is not installed in $ProgramDir."
            return
        }
        Remove-Item $Program
        Remove-Item $NewProgram, $OldProgram, $Checksums -ErrorAction SilentlyContinue
        if (Get-ChildItem -Force $ProgramDir) {
            Write-Host "Note: $ProgramDir contains other files and was kept."
        } else {
            Remove-Item $ProgramDir
        }
        Write-Host "Removed: $Program"
    }

    function Remove-DataIfWanted {
        if (-not (Test-Path $DataDir)) { return }

        Write-Host "Your settings, stored API keys, all dialogs and their images are in $DataDir."
        if (Confirm-Choice 'Delete them too? This cannot be undone.') {
            Remove-Item -Recurse -Force $DataDir
            Write-Host "Removed: $DataDir"
        } else {
            Write-Host "Kept: $DataDir"
        }
    }

    function Uninstall-Konklave {
        Assert-Stopped
        Remove-FromPath
        Remove-Program
        Remove-DataIfWanted
        Write-Host 'Konklave has been uninstalled.'
    }

    # ---- Start ------------------------------------------------------------------

    switch ($Option) {
        '' { Install-Konklave }
        '--uninstall' { Uninstall-Konklave }
        default { throw "Unknown option: $Option. Only --uninstall is available." }
    }
} @args
