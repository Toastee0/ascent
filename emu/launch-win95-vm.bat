@echo off
rem Opens the user's Win95 OSR2 VM (32MB, fresh from presetup-osr2.img) for interactive use.
rem No automation socket: nothing can drive or close this instance except you.
start "" "%~dp0bin\86Box.exe" --vmpath "%~dp0vm\w95-osr2" --rompath "%~dp0roms" --global "%~dp0vm\86box-global.cfg"
