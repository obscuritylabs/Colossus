$ErrorActionPreference = 'Stop'
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)
try { $source = $reader.ReadToEnd() } finally { $reader.Dispose() }

# Initialize a separate top-level runspace on this console host. The submitted
# source keeps its grammar, streams and explicit exit codes.
$runspace = [RunspaceFactory]::CreateRunspace($Host)
try {
    $runspace.Open()
    $setup = {
        # Windows PowerShell can fall back to C:\ when the AppContainer can
        # open the workspace but cannot enumerate its parent directories.
        if ($PWD.ProviderPath -ne [Environment]::CurrentDirectory) {
            $null = Microsoft.PowerShell.Management\New-PSDrive -Name ColossusWorkspace -PSProvider FileSystem -Root ([Environment]::CurrentDirectory) -Scope Global -ErrorAction Stop
            Microsoft.PowerShell.Management\Set-Location -LiteralPath 'ColossusWorkspace:\' -ErrorAction Stop
        }
        function global:Invoke-ColossusUnavailableGit {
            throw 'Windows Git commands require exactly one git.exe execute grant'
        }
        $git = $env:COLOSSUS_SANDBOX_GIT_EXE
        if (-not $git) { $git = 'Invoke-ColossusUnavailableGit' }
        Microsoft.PowerShell.Utility\Set-Alias -Scope Global -Name git -Value $git -ErrorAction Stop
        Microsoft.PowerShell.Utility\Set-Alias -Scope Global -Name git.exe -Value $git -ErrorAction Stop
    }
    $init = $runspace.CreatePipeline($setup.ToString(), $false)
    try { $null = $init.Invoke() } finally { $init.Dispose() }

    # ConsoleHost records the user pipeline in history to preserve its final
    # $? for a subsequent query. Windows PowerShell feeds redirected empty
    # input as an empty pipeline, including for user scripts with process {}.
    if ($PSVersionTable.PSVersion.Major -eq 5) {
        $command = $runspace.CreatePipeline('[void]0', $true)
        $command.Commands.AddScript($source)
    } else {
        $command = $runspace.CreatePipeline($source, $true)
    }
    try {
        $command.Commands[$command.Commands.Count - 1].MergeMyResults('Error', 'Output')
        $command.Commands.Add('Out-Default')
        $null = $command.Invoke()
    } catch {
        throw $_.Exception.InnerException
    } finally { $command.Dispose() }
    $status = $runspace.CreatePipeline('$global:?', $false)
    try { $success = $status.Invoke()[0] } finally { $status.Dispose() }
} finally { $runspace.Dispose() }

# Set this host's final $? without overriding an explicit exit from the script.
if (-not $success) {
    Microsoft.PowerShell.Utility\Write-Error -Message 'Command failed' -ErrorAction Ignore
}
