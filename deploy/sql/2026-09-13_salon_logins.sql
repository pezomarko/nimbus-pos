-- Salon login accounts (13.9.2026): one per salon, role cashier, home office set →
-- the session is locked to that office (see auth::Session::office_locked). No OIB on
-- purpose: the account itself cannot issue receipts, an operator must be picked.
-- Plaintext passwords are NOT in the repo (Pezo has them).
INSERT INTO users (brand_id, username, password_hash, display_name, oib, role, office_id, active, avatar_tone)
VALUES
  (1, 'galleria', '$argon2id$v=19$m=4096,t=3,p=1$MDhiODNiZTQ0MDViMjBlMw$scss8it53D+HPYMAwKUvAHNTTE84+AB9fxW3ibC10Hk', 'Salon Galleria', NULL, 'cashier', 1, true, 0),
  (1, 'ilica', '$argon2id$v=19$m=4096,t=3,p=1$OWIzZTcyZjQ2N2VkMzZkOA$C+Ek0sn9nVkd+c8AH6T00/1W3gbrkxNlnI2Kt78AoXM', 'Salon Ilica', NULL, 'cashier', 3, true, 0),
  (1, 'precko', '$argon2id$v=19$m=4096,t=3,p=1$Njg4ZWQwMTg3ODNjNWM1ZA$L+1/OdGJd74vRL6zW5lmMjXjY97TT2wEp5EU24kbCfE', 'Salon Prečko', NULL, 'cashier', 4, true, 0),
  (1, 'rixos', '$argon2id$v=19$m=4096,t=3,p=1$YjFlZTczOTYwNjVjYjQ4ZQ$vPbFMVAVlRh5FrXJLwAcdRgA9r+DYTYIX6jWYugy1To', 'Salon Rixos', NULL, 'cashier', 5, true, 0),
  (1, 'sheraton', '$argon2id$v=19$m=4096,t=3,p=1$YzI1NzNhNmU0Y2JjOTk2ZA$zZNHbvPYR71D0M+GUQdsB8krsg625LTtO8NnhlMkgWI', 'Salon Sheraton', NULL, 'cashier', 7, true, 0),
  (1, 'sigecica', '$argon2id$v=19$m=4096,t=3,p=1$MWNkYzEwNjFlZmExMmE1Yg$nt3D3QvR4WzRy2/sXTbfcKpf3ZUf3tIFLlir1LmDaUE', 'Salon Sigečica', NULL, 'cashier', 9, true, 0),
  (1, 'jaruscica', '$argon2id$v=19$m=4096,t=3,p=1$MjQ0N2Y3MDQwMzgyMTJiOQ$KJkmdp5lNawwvkYQWVBubK41qxNysdUzVumSv+5jRuQ', 'Salon Jaruščica', NULL, 'cashier', 10, true, 0)
ON CONFLICT (username) DO UPDATE SET password_hash = EXCLUDED.password_hash, office_id = EXCLUDED.office_id,
  role = 'cashier', active = true, session_epoch = users.session_epoch + 1;
