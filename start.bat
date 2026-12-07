@echo off
rem Double-click entry point: runs start.ps1 with any arguments passed through.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0start.ps1" %*
