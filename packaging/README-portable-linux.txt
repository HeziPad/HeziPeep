HeziBoop (portable)
===================

Run ./heziboop. Nothing is installed.

Everything HeziBoop keeps (its identity, chat history, settings) is stored in the
"data" folder next to the program, so you can carry this folder on a USB stick.
Keep the "data" folder: without it, HeziBoop stores its data in ~/.config.
Received files go to ~/Downloads/HeziBoop unless you choose another folder in Settings.

Requirements: a desktop with WebKitGTK 4.1 and GTK 3 (Ubuntu 22.04+, Debian 12+,
Fedora 38+ and most current distributions). Screen sharing needs PipeWire and the
desktop portal (standard on GNOME and KDE). For other systems use the AppImage:
put an empty "data" folder next to the .AppImage file to make it portable too.

If a firewall is active, allow UDP ports 45454-45457 and 45460-45463.
