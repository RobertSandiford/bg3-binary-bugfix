# Asks the loaded BinaryBugfix.dll to remove its hooks and unload.
# Do not free the module from outside: that leaves the hooks in place and crashes the game.
$ErrorActionPreference = 'Stop'
[System.Threading.EventWaitHandle]::OpenExisting('Local\BinaryBugfixUnload').Set() | Out-Null
