$ErrorActionPreference = 'Stop'
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)
try { $invocation = Microsoft.PowerShell.Utility\ConvertFrom-Json -InputObject $reader.ReadToEnd() } finally { $reader.Dispose() }
$source = $invocation.source

# Initialize a separate top-level runspace on this console host. The submitted
# source keeps its grammar, streams and explicit exit codes.
$runspace = [RunspaceFactory]::CreateRunspace($Host)
try {
    $runspace.Open()
    $setup = {
        param($driveRoot, $location)
        # Windows PowerShell can fall back to C:\ when the AppContainer can
        # open the workspace but cannot enumerate its parent directories.
        if ($PWD.ProviderPath -ne [Environment]::CurrentDirectory) {
            $null = Microsoft.PowerShell.Management\New-PSDrive -Name ColossusWorkspace -PSProvider FileSystem -Root $driveRoot -Scope Global -ErrorAction Stop
            Microsoft.PowerShell.Management\Set-Location -LiteralPath "ColossusWorkspace:\$location" -ErrorAction Stop
        }
    }
    $init = $runspace.CreatePipeline($setup.ToString(), $false)
    $init.Commands[0].Parameters.Add('driveRoot', $invocation.drive_root)
    $init.Commands[0].Parameters.Add('location', $invocation.location)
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
