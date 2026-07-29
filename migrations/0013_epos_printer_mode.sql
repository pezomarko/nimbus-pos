-- Epson ePOS-Print: the browser (on the salon LAN, next to the printer) posts
-- the ESC/POS job to the printer's local HTTP endpoint. Works with a remote
-- server and NAT because the server never talks to the printer — the client
-- device does. Supported by Epson TM-T20IV, TM-T88VI/VII, TM-m30 and other
-- TM printers with a network interface.

ALTER TABLE registers DROP CONSTRAINT registers_printer_mode_check;
ALTER TABLE registers ADD CONSTRAINT registers_printer_mode_check
    CHECK (printer_mode IN ('browser', 'network', 'webusb', 'rawbt', 'cloudprnt', 'epos'));
