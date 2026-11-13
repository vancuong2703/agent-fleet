@echo off
setlocal DisableDelayedExpansion
set "DSH_CHAT_NODE=node"
if exist "%~dp0..\..\runtime\node.exe" set "DSH_CHAT_NODE=%~dp0..\..\runtime\node.exe"
"%DSH_CHAT_NODE%" "%~dp0bin\dsh-chat.mjs" %*
exit /b %errorlevel%
