@echo off
title ClipTrim ci-watch
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0ci-watch.ps1"
