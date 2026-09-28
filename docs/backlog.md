# Nimbus POS — backlog

## Integracija kartičnog terminala s blagajnom (ODGOĐENO, 14.9.2026.)

**Cilj:** blagajna šalje iznos na terminal, rezultat (shema, zadnje 4, auth kod) vraća se u Nimbus i ispisuje na fiskalnom računu; nema ručnog pretipkavanja, refund iz blagajne.

**Stanje 14.9.2026.**
- ZABA (1,5 %): Verifone/Castles preko Atosa, bez javnog ECR API-ja; integracija samo za certificirane POS vendore (Payten/Remaris). Ne uklapa se u web blagajnu.
- Teya (ponuda 1,19 %): Bruno (Teya) potvrdio da POSLink integracija radi samo s većim postojećim POS sustavima → za Nimbus nije opcija. Dodatni troškovi: najam terminala mjesečno + ugovorno razdoblje + naknada za raniji raskid, naknada za minimalni mjesečni promet (Uvjeti plaćanja čl. 4.10–4.14), non-EU/poslovne kartice iznad blended stope, naknade za povrat se ne vraćaju.
- Stripe Terminal (1,4 % + 0,10 €): jedini s dokumentiranim server-driven API-jem za vlastitu web blagajnu (Reader S710 259 €/kom ili WisePOS E; Tap to Pay Android = nativni SDK + 0,10 €/tap, HR u public previewu). Isti live račun kao shop.
- Tap-to-phone (ZABA SoftPOS, Teya/Stripe/Viva Tap to Pay): svi traže nativnu Android aplikaciju (NFC nedostupan iz browsera) → wrapper app; ZABA SoftPOS nema integraciju uopće. Ima smisla samo za rad na terenu (svečane frizure, make-up).

**Stvarne brojke (wshp prod, kartični računi 1.9.2025.–12.9.2026., 5 salona):** 5 061 računa, 232 832 €, prosjek 46,0 €, medijan 40 €; kolovoz 2026: 783 računa / 35 966 €. Kartice = 47 % računa. Efektivno na kolovoz: Teya 428 €, ZABA 539 €, Stripe 582 € (1,62 %), Stripe Tap to Pay 660 €.

**Zašto odgođeno:** 2 salona još nemaju kartično plaćanje, webshop nije u produkciji, Stripe je ~45 €/mj skuplji od ZABA-e; jedina dobit je integracija. Ponovno procijeniti za nekoliko mjeseci s boljom projekcijom volumena.

**Kad se vratimo na ovo:**
1. Uzeti Teyinu pisanu ponudu (1,19 %) i tražiti od ZABA-e da je prati (bez promjene sustava).
2. Stripe sales: custom pricing / IC+ ili ukidanje fiksnih 0,10 € na Terminalu; priložiti Teya ponudu i projekciju volumena (svi saloni + shop). Ispod ~80 k $/mj Stripe rijetko pregovara; konkurentska ponuda je jedina poluga.
3. Struktura računa: Stripe račun je po pravnoj osobi → jedan račun po firmi (grupa + partnerski saloni Sigečica/Jaruščica), readeri se registriraju na račun firme kojoj salon pripada; Stripe Organizations za zajednički dashboard i jedan komercijalni dogovor za sve račune. Isto vrijedi i za banku/Teyu (MID po firmi), nije Stripe-specifičan nedostatak, ali dijeli volumen u pregovorima.
4. Nimbus implementacija (~2 dana): tablica terminala po salonu/blagajni, korak „Kartica“ → PaymentIntent → reader, webhook/poll, timeout/otkazivanje, podaci kartice na 72 mm računu, refund, ručni fallback „Kartica“ ostaje („sale must always be possible“). Test na simuliranom readeru prije hardvera; pilot u jednom salonu.
