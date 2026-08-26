-- Android "ESC/POS Print Service" (LoopedLabs) deep link — the way the legacy
-- wshp POS printed: the phone opens print://escpos.org/escpos/bt/print?…&src='URL'
-- and the app fetches the receipt HTML from a signed, session-free URL and
-- prints it on its paired Bluetooth printer. Lets every office keep its
-- existing phone + printer on day one of the cutover.
ALTER TABLE registers DROP CONSTRAINT registers_printer_mode_check;
ALTER TABLE registers ADD CONSTRAINT registers_printer_mode_check
    CHECK (printer_mode IN ('browser', 'network', 'webusb', 'rawbt', 'cloudprnt', 'epos', 'escpos_service'));
