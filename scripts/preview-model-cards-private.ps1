# Windows PowerShell supplies the .NET Framework overload that applies a DACL at creation.
param(
    [Parameter(Mandatory, Position=0)][string]$Root,
    [Parameter(Mandatory, Position=1, ValueFromRemainingArguments)][string[]]$Directories
)
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
try { $owner = $identity.User } finally { $identity.Dispose() }
$trusted = @($owner.Value, 'S-1-5-18', 'S-1-5-32-544')
$trustedAncestors = $trusted + 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
# Match the native namespace check, including an unmapped GENERIC_ALL grant.
$namespaceRights = 0x10000000 -bor [int][Security.AccessControl.FileSystemRights]'DeleteSubdirectoriesAndFiles, Delete, ChangePermissions, TakeOwnership'
$inheritance = [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit'
$privateAcl = [Security.AccessControl.DirectorySecurity]::new()
$privateAcl.SetAccessRuleProtection($true, $false)
$privateAcl.SetOwner($owner)
$privateAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($owner, 'FullControl', $inheritance, 'None', 'Allow'))

function Read-EntryAcl([string]$Path, [bool]$Directory) {
    $attributes = [IO.File]::GetAttributes($Path)
    if ([bool]($attributes -band [IO.FileAttributes]::Directory) -ne $Directory -or
        ($attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected or linked preview path: $Path"
    }
    $security = if ($Directory) { [IO.Directory]::GetAccessControl($Path) } else { [IO.File]::GetAccessControl($Path) }
    $acl = [Security.AccessControl.RawSecurityDescriptor]::new($security.GetSecurityDescriptorBinaryForm(), 0)
    if ($null -eq $acl.DiscretionaryAcl) { throw "Missing preview access controls: $Path" }
    foreach ($ace in $acl.DiscretionaryAcl) {
        if ($ace.AceType -notin @('AccessAllowed','AccessDenied')) { throw "Unsupported preview access rule: $Path" }
    }
    return $acl
}

for ($parent = [IO.Directory]::GetParent($Root); $parent; $parent = $parent.Parent) {
    $acl = Read-EntryAcl $parent.FullName $true
    if ($acl.Owner.Value -notin $trustedAncestors) { throw "Unsafe preview parent: $parent" }
    foreach ($rule in $acl.DiscretionaryAcl) {
        # OWNER RIGHTS is bound to the directory owner checked above.
        if ($rule.AceType -eq 'AccessAllowed' -and $rule.SecurityIdentifier.Value -notin ($trustedAncestors + 'S-1-3-4') -and
            -not ([int]$rule.AceFlags -band [int][Security.AccessControl.AceFlags]::InheritOnly) -and
            ($rule.AccessMask -band $namespaceRights)) { throw "Unsafe preview parent: $parent" }
    }
}

function Assert-PrivateEntry([string]$Path, [bool]$Directory) {
    $acl = Read-EntryAcl $Path $Directory
    $rules = $acl.DiscretionaryAcl
    if ($acl.Owner.Value -notin $trusted -or $rules.Count -eq 0) {
        throw "Expected an owner-private preview path: $Path"
    }
    foreach ($rule in $rules) {
        if ($rule.AceType -eq 'AccessAllowed' -and $rule.SecurityIdentifier.Value -notin $trusted) {
            throw "Preview path grants another principal access: $Path"
        }
    }
    $inheritFlags = [int][Security.AccessControl.AceFlags]'ContainerInherit, ObjectInherit'
    if ($Directory -and -not ($rules | Where-Object {
        $_.AceType -eq 'AccessAllowed' -and $_.SecurityIdentifier.Value -eq $owner.Value -and
        ([int]$_.AceFlags -band $inheritFlags) -eq $inheritFlags
    })) { throw "Preview directory must pass its private permissions to children: $Path" }
}

foreach ($path in @($Root) + $Directories) {
    [void][IO.Directory]::CreateDirectory($path, $privateAcl)
    Assert-PrivateEntry $path $true
}
$state = Join-Path $Root 'preview-state.json'
if (Test-Path -LiteralPath $state) { Assert-PrivateEntry $state $false }
