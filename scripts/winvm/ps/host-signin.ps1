# Runs on the Hyper-V host. common.sh (winvm_signin) prepends $a (base64 JSON: name) and
# $pw (lab's password, read from the guest at use time; never printed).
# Types the password into the guest's sign-in screen with the Hyper-V
# synthetic keyboard, as a person at the console would.
$ErrorActionPreference = 'Stop'
if (!$pw) { throw 'no password was passed' }
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ns = 'root\virtualization\v2'
$vm = Get-CimInstance -Namespace $ns -ClassName Msvm_ComputerSystem -Filter "ElementName='$($p.name)'"
$kb = Get-CimAssociatedInstance -InputObject $vm -ResultClassName Msvm_Keyboard
function Key([int]$vk) { [void](Invoke-CimMethod -InputObject $kb -MethodName TypeKey -Arguments @{ keyCode = $vk }) }
# Wake the lock screen and clear the field, then type and submit.
Key 0x0D; Start-Sleep -Seconds 2
Key 0x1B; Start-Sleep -Seconds 1
Key 0x0D; Start-Sleep -Seconds 2
$r = Invoke-CimMethod -InputObject $kb -MethodName TypeText -Arguments @{ asciiText = $pw }
if ($r.ReturnValue -ne 0) { throw "TypeText returned $($r.ReturnValue)" }
Start-Sleep -Milliseconds 300
Key 0x0D
'typed'
