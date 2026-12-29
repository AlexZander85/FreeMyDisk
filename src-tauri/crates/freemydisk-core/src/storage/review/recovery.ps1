$ErrorActionPreference = 'Stop'
$restore = $null
$shadows = $null
$used = $null
$allocated = $null
try {
    $restore = @(Get-CimInstance -Namespace root/default -ClassName SystemRestore -Property SequenceNumber -OperationTimeoutSec 8).Count
} catch { $restore = $null }
try {
    $shadows = @(Get-CimInstance -ClassName Win32_ShadowCopy -Property ID -OperationTimeoutSec 8).Count
} catch { $shadows = $null }
try {
    $stores = @(Get-CimInstance -ClassName Win32_ShadowStorage -OperationTimeoutSec 8)
    $used = [uint64]0
    $allocated = [uint64]0
    foreach ($store in $stores) {
        if ($null -eq $store.UsedSpace -or $null -eq $store.AllocatedSpace) { throw 'Missing storage size' }
        $used += [uint64]$store.UsedSpace
        $allocated += [uint64]$store.AllocatedSpace
    }
} catch {
    $used = $null
    $allocated = $null
}
[pscustomobject]@{points=$restore; shadows=$shadows; used=$used; allocated=$allocated} | ConvertTo-Json -Compress
