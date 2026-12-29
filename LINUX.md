# TinyPDF for x86-64 Ubuntu

Extract the entire portable archive and run ./tinypdf [file.pdf ...].
Keep libpdfium.so next to the executable. For desktop registration use
sudo apt install ./TinyPDF-linux-x64.deb and remove with sudo apt remove tinypdf.
Choose TinyPDF from Open With. No default viewer is explicitly set.
User state remains under XDG_STATE_HOME or ~/.local/state/tinypdf.

Portable dependencies on Ubuntu 22.04 and 24.04:

    sudo apt install libx11-6 libx11-xcb1 libxcursor1 libxrandr2 libxi6 libxkbcommon-x11-0 libwayland-client0 libfontconfig1 fonts-dejavu-core xdg-desktop-portal xdg-desktop-portal-gtk cups-client zenity qpdf tesseract-ocr-eng tesseract-ocr espeak-ng

Printing needs a configured CUPS queue. Choose a printer and optional ranges in
More > Print. Speech uses local eSpeak NG with the system audio output. For OCR,
install the appropriate Tesseract language packs and set TINYPDF_OCR_LANGUAGE
(e.g. eng+hin). Desktop file dialogs need a running portal backend.
WSL requires WSL2 with WSLg. Rust and PowerShell are unnecessary for readers.
