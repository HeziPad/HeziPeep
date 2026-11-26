HeziBoop (portable)
===================

Run HeziBoop.exe. Nothing is installed.

Everything HeziBoop keeps (its identity, chat history, settings) is stored in the
"data" folder next to HeziBoop.exe, so you can carry this folder on a USB stick.
Keep the "data" folder: without it, HeziBoop stores its data in your Windows profile.
Received files go to Downloads\HeziBoop unless you choose another folder in Settings.

First start on each PC
----------------------
Windows Firewall asks whether HeziBoop may use the network. Allow it on PRIVATE
networks, otherwise other computers can't find or reach this one.
(If you missed the prompt: Windows Security > Firewall & network protection >
Allow an app through firewall.)

Requirements: Windows 10 (1903 or later) or Windows 11. HeziBoop uses Microsoft Edge
WebView2, which is part of Windows 11 and current Windows 10. If it is missing, use
the HeziBoop installer instead: it includes WebView2 and works without internet.

Network: UDP ports 45454-45457 (discovery) and 45460-45463 (connections).
