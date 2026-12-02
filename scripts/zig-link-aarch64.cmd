REM SPDX-License-Identifier: AGPL-3.0-or-later
REM Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
@echo off
python "%~dp0zig_link.py" %*
exit /b %ERRORLEVEL%
