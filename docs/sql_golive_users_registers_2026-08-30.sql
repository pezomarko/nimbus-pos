-- nimbus-pos go-live 30.8.2026: operators per salon (source: Nimbus Booking staff list) + new registers
-- Offices: 1 Galleria, 3 Ilica, 4 Prečko, 5 Rixos, 7 Sheraton, 9 Sigečica, 10 Jaruščica
BEGIN;
-- wshp cashiers were migrated inactive (never had passwords) → activate current staff, home office per Booking
UPDATE users SET active=true, office_id=1 WHERE username IN ('user12085','user17186','user87526','user90600');            -- Čović, Štruk, Kardov, Popić
UPDATE users SET active=true, office_id=1, display_name='Antonija Prekpalaj' WHERE username='user14940';                   -- ex Gaši, same OIB
UPDATE users SET active=true, office_id=3 WHERE username IN ('user14949','user40572','user103024','user103230');           -- Šešerin, L. Tolić, Vitko, Mravak
UPDATE users SET active=true, office_id=3, display_name='Ivana Blažević' WHERE username='user14931';                      -- back 14.9.2026
UPDATE users SET active=true, office_id=4 WHERE username IN ('user37513','user78493','user101418','user102572');          -- Antolek, Franjić, Devunić, Matijašić
UPDATE users SET active=true, office_id=5 WHERE username IN ('user15039','dominikovicbarbara@gmail.com');                 -- M. Herceg, Dominiković
UPDATE users SET active=true, office_id=7 WHERE username IN ('user40581','user40592');                                     -- Džakula, Radić (leaves 3.9.)
UPDATE users SET display_name='Jadranka Pezo', office_id=NULL WHERE username='studio.marcela@yahoo.com';
UPDATE users SET office_id=NULL WHERE username IN ('admin@mail.com','marcela.pezo95@gmail.com');                          -- admins = floaters
-- staff in Booking but not in wshp/Nimbus (random Argon2 secret: switchable at the till, cannot log in)
INSERT INTO users (brand_id, username, password_hash, display_name, oib, role, office_id, active)
SELECT 1, v.username, v.hash, v.name, v.oib, 'cashier', v.office, true
FROM (VALUES
  ('user64153','<argon2id hash of a random secret>','Ela Bulum','93989486665',5),
  ('user56515','<argon2id hash of a random secret>','Ivana Prlenda','93772363509',7),
  ('user101357','<argon2id hash of a random secret>','Ivana Petrinić','75685459509',1),
  ('mihaela.kukrika','<argon2id hash of a random secret>','Mihaela Kukrika',NULL,5),
  ('jana.tolic','<argon2id hash of a random secret>','Jana Tolić',NULL,1),
  ('valentina.smolcic','<argon2id hash of a random secret>','Valentina Smolčić',NULL,9),
  ('ivona.cvetko','<argon2id hash of a random secret>','Ivona Cvetko',NULL,9),
  ('anamarija.srsen','<argon2id hash of a random secret>','Anamarija Sršen',NULL,9),
  ('barbara.santek','<argon2id hash of a random secret>','Barbara Šantek',NULL,9),
  ('tina.skrlin','<argon2id hash of a random secret>','Tina Škrlin',NULL,10),
  ('sandra.palej','<argon2id hash of a random secret>','Sandra Palej',NULL,10),
  ('zeljka.breljak','<argon2id hash of a random secret>','Željka Breljak',NULL,10),
  ('sara.baricevic','<argon2id hash of a random secret>','Sara Baričević',NULL,10),
  ('monika.makarun','<argon2id hash of a random secret>','Monika Makarun',NULL,10),
  ('petra.drenski','<argon2id hash of a random secret>','Petra Drenski',NULL,10),
  ('kristina.susic','<argon2id hash of a random secret>','Kristina Sušić',NULL,10)
) AS v(username, hash, name, oib, office)
WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.username = v.username);
-- spread avatar colours for operators that still have the default tone
UPDATE users u SET avatar_tone = t.tone
FROM (SELECT id, ((row_number() OVER (ORDER BY id)) % 10)::smallint AS tone FROM users
      WHERE active AND role IN ('admin','owner','manager','cashier')) t
WHERE u.id = t.id AND u.avatar_tone = 0;
-- new fiscal device per salon (fresh sequence 1/PJIG/5 …); legacy device 4 stays for history, deactivated
INSERT INTO registers (office_id, name, device_code, printer_mode, printer_addr, printer_width, printer_charset, printer_cut, printer_drawer)
SELECT r.office_id, 'Blagajna 5', 5,
       CASE WHEN r.printer_mode = 'browser' THEN 'escpos_service' ELSE r.printer_mode END,
       r.printer_addr, r.printer_width, r.printer_charset, r.printer_cut, r.printer_drawer
FROM registers r
WHERE r.device_code = 4 AND r.office_id IN (1,3,4,5,7)
  AND NOT EXISTS (SELECT 1 FROM registers x WHERE x.office_id = r.office_id AND x.device_code = 5);
UPDATE registers SET active = false WHERE device_code = 4 AND office_id IN (1,3,4,5,7);
COMMIT;
SELECT o.name AS office, u.id, u.display_name, u.role, u.active, u.oib FROM users u LEFT JOIN offices o ON o.id=u.office_id WHERE u.active ORDER BY u.office_id NULLS FIRST, u.display_name;
SELECT id, office_id, device_code, name, active, printer_mode, printer_addr FROM registers WHERE device_code <> 99 ORDER BY office_id, device_code;
