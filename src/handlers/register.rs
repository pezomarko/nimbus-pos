use askama::Template;
use axum::extract::State;
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use chrono::Datelike;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::PgPool;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Cash in the drawer for the current (Zagreb) business day.
///
/// Automatic offices (default): the standing float (`registers.float_amount`)
/// plus today's cash sales and non-polog movements — the drawer is assumed
/// emptied back to the float at close, so nothing else carries over and no
/// daily booking is needed. Manual offices: today's booked movements (polog,
/// in/out, payout) plus today's cash sales, exactly as journalled.
pub async fn current_cash(pool: &PgPool, register_id: i64) -> AppResult<Decimal> {
    cash_for_day(pool, register_id, today_zg()).await
}

pub(crate) fn today_zg() -> chrono::NaiveDate {
    chrono::Utc::now().with_timezone(&Zagreb).date_naive()
}

/// Drawer cash for one (Zagreb) business day — see [`current_cash`]. Days in
/// the past are valued with the register's *current* standing float, which is
/// what the automatic cycle assumes stays in the drawer overnight.
pub async fn cash_for_day(pool: &PgPool, register_id: i64, day: chrono::NaiveDate) -> AppResult<Decimal> {
    let (manual, float_amount, net_all, float_booked, cash_sales, voucher_cash): (bool, Decimal, Decimal, Decimal, Decimal, Decimal) =
        sqlx::query_as(
            "SELECT o.register_manual, r.float_amount,
                    COALESCE((SELECT SUM(CASE WHEN kind IN ('cash_out','payout') THEN -amount ELSE amount END)
                              FROM register_movements WHERE register_id = r.id
                                AND (created_at AT TIME ZONE 'Europe/Zagreb')::date = $2), 0),
                    COALESCE((SELECT SUM(amount) FROM register_movements
                              WHERE register_id = r.id AND kind = 'opening_float'
                                AND (created_at AT TIME ZONE 'Europe/Zagreb')::date = $2), 0),
                    COALESCE((SELECT SUM(total - voucher_amount) FROM invoices
                              WHERE register_id = r.id AND payment_method = 'cash'
                                AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = $2), 0),
                    -- poklon bonovi prodani za gotovinu: novac je u ladici, nije promet
                    COALESCE((SELECT SUM(face_value) FROM vouchers
                              WHERE sold_register_id = r.id AND payment_method = 'cash' AND status <> 'void'
                                AND (sold_at AT TIME ZONE 'Europe/Zagreb')::date = $2), 0)
             FROM registers r JOIN offices o ON o.id = r.office_id
             WHERE r.id = $1",
        )
        .bind(register_id)
        .bind(day)
        .fetch_one(pool)
        .await?;
    let cash_sales = cash_sales + voucher_cash;
    Ok(if manual {
        net_all + cash_sales
    } else {
        // Booked pologs don't double-count on top of the standing float.
        float_amount + (net_all - float_booked) + cash_sales
    })
}

/// Note stored on closings written by [`auto_close_once`]; the Dnevnik marks
/// such rows as "auto" so a real count is distinguishable.
pub const AUTO_CLOSE_NOTE: &str = "Automatski zaključeno u 00:00 (bez brojanja)";
/// Days before the Nimbus cutover belong to wshp and are never auto-closed.
const AUTO_CLOSE_FROM: &str = "2026-09-14";

/// Nightly day-close for automatic-mode registers. Salons empty the drawer
/// down to the polog every evening, so a day nobody closed by hand is closed
/// with counted = expected shortly after midnight (Zagreb). Runs once at
/// start-up too, so days missed while the process was down are caught up.
pub async fn auto_close_sweeper(pool: PgPool) {
    loop {
        match auto_close_once(&pool).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(closed = n, "auto day-close: closed unclosed days"),
            Err(e) => tracing::error!(error = %e, "auto day-close failed"),
        }
        // Next 00:05 Zagreb.
        let now = chrono::Utc::now().with_timezone(&Zagreb);
        let next_day = now.date_naive() + chrono::Duration::days(1);
        let target = next_day
            .and_hms_opt(0, 5, 0)
            .unwrap()
            .and_local_timezone(Zagreb)
            .single()
            .unwrap_or_else(|| (next_day.and_hms_opt(1, 5, 0).unwrap()).and_local_timezone(Zagreb).earliest().unwrap());
        let wait = (target.with_timezone(&chrono::Utc) - chrono::Utc::now())
            .to_std()
            .unwrap_or(std::time::Duration::from_secs(60));
        tokio::time::sleep(wait).await;
    }
}

/// Close every past day (since the cutover) that has receipts, cash movements
/// or cash voucher sales on an automatic-mode register and no closing yet.
/// Returns the number of closings written.
pub async fn auto_close_once(pool: &PgPool) -> AppResult<u64> {
    let today = today_zg();
    let open: Vec<(i64, i64, chrono::NaiveDate)> = sqlx::query_as(
        "WITH days AS (
             SELECT register_id, (issued_at AT TIME ZONE 'Europe/Zagreb')::date AS d FROM invoices
             UNION SELECT register_id, (created_at AT TIME ZONE 'Europe/Zagreb')::date FROM register_movements
             UNION SELECT sold_register_id, (sold_at AT TIME ZONE 'Europe/Zagreb')::date FROM vouchers
                    WHERE sold_register_id IS NOT NULL AND payment_method = 'cash' AND status <> 'void')
         SELECT DISTINCT r.id, r.office_id, days.d
         FROM days JOIN registers r ON r.id = days.register_id
         JOIN offices o ON o.id = r.office_id
         WHERE r.active AND NOT o.register_manual
           AND days.d >= $1::date AND days.d < $2
           AND NOT EXISTS (SELECT 1 FROM register_closings c WHERE c.register_id = r.id AND c.day = days.d)
         ORDER BY days.d, r.id",
    )
    .bind(AUTO_CLOSE_FROM)
    .bind(today)
    .fetch_all(pool)
    .await?;
    if open.is_empty() {
        return Ok(0);
    }
    // Nobody counted: attribute to the bootstrap admin (the note marks it as automatic).
    let (user_id,): (i64,) =
        sqlx::query_as("SELECT id FROM users WHERE role = 'admin' ORDER BY active DESC, id LIMIT 1")
            .fetch_one(pool)
            .await?;
    let mut n = 0;
    for (register_id, _office_id, day) in open {
        let expected = cash_for_day(pool, register_id, day).await?;
        let done = sqlx::query(
            "INSERT INTO register_closings (register_id, day, expected, counted, note, user_id)
             VALUES ($1, $2, $3, $3, $4, $5)
             ON CONFLICT (register_id, day) DO NOTHING",
        )
        .bind(register_id)
        .bind(day)
        .bind(expected)
        .bind(AUTO_CLOSE_NOTE)
        .bind(user_id)
        .execute(pool)
        .await?;
        n += done.rows_affected();
    }
    Ok(n)
}

#[derive(Template)]
#[template(path = "pages/register.html")]
struct RegisterPage {
    s: Session,
    active: &'static str,
    register_name: String,
    cash: String,
    cash_raw: String,
    /// Blagajnički maksimum exceeded — deposit the surplus.
    over_max: bool,
    cash_max: String,
    /// Office keeps the manual knjiženje journal instead of the automatic
    /// daily cycle (offices.register_manual).
    manual: bool,
    /// Standing polog (automatic mode) — stays in the drawer every day.
    float_amount: String,
    float_input: String,
    /// How today's drawer amount is composed: polog, cash sales, uplate, isplate.
    cash_sales_today: String,
    cash_in_today: String,
    cash_out_today: String,
    /// Today by payment: label, amount, count (always Gotovina/Kartica/Transakcijski račun, others when present).
    today_by_payment: Vec<(String, String, i64)>,
    today_total: String,
    today_count: i64,
    vouchers_today: Vec<(String, String, i64)>,
    tips_today: Vec<(String, String)>,
    /// Dnevnik for the selected month: day, iso date, gotovina, kartica, ostalo, promet, računa, brojano, razlika, closed
    days: Vec<DayRow>,
    month: String,
    month_label: String,
    prev_month: String,
    next_month: String,
    month_total: String,
    month_cash: String,
    month_card: String,
    movements: Vec<(String, String, String, String, String)>, // when, kind, amount, note, user
    can_payout: bool,
    print_html: String,
    /// Today's closing, when the drawer was already counted.
    closed_today: Option<(String, String, String)>, // counted, difference, by
}

pub struct DayRow {
    pub label: String,
    pub iso: String,
    pub cash: String,
    pub card: String,
    pub other: String,
    pub total: String,
    pub n: i64,
    pub counted: String,
    pub diff: String,
    pub diff_neg: bool,
    pub closed: bool,
    /// Closed by the nightly job, not counted by hand.
    pub auto: bool,
}

#[derive(Deserialize, Default)]
pub struct RegisterQuery {
    #[serde(default)]
    pub month: String,
}

pub async fn state(
    State(state): State<AppState>,
    s: Session,
    axum::extract::Query(q): axum::extract::Query<RegisterQuery>,
) -> AppResult<Html<String>> {
    let cash = current_cash(&state.pool, s.register_id).await?;
    let (cash_max,): (Decimal,) =
        sqlx::query_as("SELECT cash_max FROM companies WHERE id = $1")
            .bind(s.company_id)
            .fetch_one(&state.pool)
            .await?;
    let (manual, float_amount, register_name): (bool, Decimal, String) = sqlx::query_as(
        "SELECT o.register_manual, r.float_amount, r.name
         FROM registers r JOIN offices o ON o.id = r.office_id WHERE r.id = $1",
    )
    .bind(s.register_id)
    .fetch_one(&state.pool)
    .await?;

    // Today's drawer composition.
    let (cash_sales_today, cash_in_today, cash_out_today): (Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT COALESCE((SELECT SUM(total - voucher_amount) FROM invoices
                          WHERE register_id = $1 AND payment_method = 'cash'
                            AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0)
              + COALESCE((SELECT SUM(face_value) FROM vouchers
                          WHERE sold_register_id = $1 AND payment_method = 'cash' AND status <> 'void'
                            AND (sold_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0),
                COALESCE((SELECT SUM(amount) FROM register_movements WHERE register_id = $1 AND kind = 'cash_in'
                            AND (created_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0),
                COALESCE((SELECT SUM(amount) FROM register_movements WHERE register_id = $1 AND kind IN ('cash_out', 'payout')
                            AND (created_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0)",
    )
    .bind(s.register_id)
    .fetch_one(&state.pool)
    .await?;

    let tip_rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>)> = sqlx::query_as(
        "SELECT COALESCE(tip_method, payment_method), SUM(tip_amount) FROM invoices
         WHERE register_id = $1 AND tip_amount <> 0
           AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date
         GROUP BY 1",
    )
    .bind(s.register_id)
    .fetch_all(&state.pool)
    .await?;
    let tips_today = tip_rows
        .into_iter()
        .map(|(p, sum)| (p.label().to_string(), eur(sum.unwrap_or_default())))
        .collect();

    let (mut today_by_payment, today_total, vouchers_today) = today_breakdown(&state.pool, s.register_id).await?;
    let today_count: i64 = today_by_payment.iter().map(|r| r.2).sum();
    // Always list the three everyday methods so a zero is visible.
    for label in ["Gotovina", "Kartica", "Transakcijski račun"] {
        if !today_by_payment.iter().any(|r| r.0 == label) {
            today_by_payment.push((label.to_string(), eur(Decimal::ZERO), 0));
        }
    }
    let order = |l: &str| match l { "Gotovina" => 0, "Kartica" => 1, "Transakcijski račun" => 2, _ => 3 };
    today_by_payment.sort_by_key(|r| order(&r.0));

    // Dnevnik: per-day breakdown by payment for the whole office, one month.
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let month_start = chrono::NaiveDate::parse_from_str(&format!("{}-01", q.month), "%Y-%m-%d")
        .unwrap_or_else(|_| today.with_day(1).unwrap());
    let month = month_start.format("%Y-%m").to_string();
    let month_label = format!("{} {}", HR_MONTHS[month_start.month0() as usize], month_start.year());
    let prev_month = (month_start - chrono::Duration::days(1)).format("%Y-%m").to_string();
    let next_month = (month_start + chrono::Duration::days(32)).with_day(1).unwrap().format("%Y-%m").to_string();

    let day_rows: Vec<(chrono::NaiveDate, Decimal, Decimal, Decimal, Decimal, i64)> = sqlx::query_as(
        "SELECT d, SUM(cash), SUM(card), SUM(other), SUM(total), COUNT(*)
         FROM (SELECT (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date AS d,
                      CASE WHEN i.payment_method = 'cash' THEN i.total - i.voucher_amount ELSE 0 END AS cash,
                      CASE WHEN i.payment_method = 'card' THEN i.total - i.voucher_amount ELSE 0 END AS card,
                      CASE WHEN i.payment_method IN ('cash', 'card') THEN i.voucher_amount ELSE i.total END AS other,
                      i.total
               FROM invoices i
               WHERE i.office_id = $1
                 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2::date
                 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < ($2::date + interval '1 month')) x
         GROUP BY d ORDER BY d DESC",
    )
    .bind(s.office_id)
    .bind(month_start)
    .fetch_all(&state.pool)
    .await?;
    let closings: Vec<(chrono::NaiveDate, Decimal, Decimal, String)> = sqlx::query_as(
        "SELECT c.day, c.expected, c.counted, c.note FROM register_closings c
         JOIN registers r ON r.id = c.register_id
         WHERE r.office_id = $1 AND c.day >= $2::date AND c.day < ($2::date + interval '1 month')",
    )
    .bind(s.office_id)
    .bind(month_start)
    .fetch_all(&state.pool)
    .await?;
    let mut month_total = Decimal::ZERO;
    let mut month_cash = Decimal::ZERO;
    let mut month_card = Decimal::ZERO;
    let days = day_rows
        .into_iter()
        .map(|(d, cash, card, other, total, n)| {
            month_total += total;
            month_cash += cash;
            month_card += card;
            let closing = closings.iter().find(|c| c.0 == d);
            let diff = closing.map(|c| c.2 - c.1);
            DayRow {
                label: d.format("%d.%m.").to_string() + " " + HR_WEEKDAYS[d.weekday().num_days_from_monday() as usize],
                iso: d.to_string(),
                cash: eur(cash),
                card: eur(card),
                other: if other.is_zero() { String::new() } else { eur(other) },
                total: eur(total),
                n,
                counted: closing.map(|c| eur(c.2)).unwrap_or_default(),
                diff: diff.map(|v| if v.is_zero() { "0,00".to_string() } else { eur(v) }).unwrap_or_default(),
                diff_neg: diff.map(|v| v < Decimal::ZERO).unwrap_or(false),
                closed: closing.is_some(),
                auto: closing.map(|c| c.3 == AUTO_CLOSE_NOTE).unwrap_or(false),
            }
        })
        .collect();

    let movements: Vec<(chrono::DateTime<chrono::Utc>, String, Decimal, String, String)> =
        sqlx::query_as(
            "SELECT m.created_at, m.kind::text, m.amount, m.note, u.display_name
             FROM register_movements m JOIN users u ON u.id = m.user_id
             WHERE m.register_id = $1 ORDER BY m.id DESC LIMIT 12",
        )
        .bind(s.register_id)
        .fetch_all(&state.pool)
        .await?;
    let movements = movements
        .into_iter()
        .map(|(at, kind, amount, note, user)| {
            (
                at.with_timezone(&Zagreb).format("%d.%m. %H:%M").to_string(),
                movement_label(&kind).to_string(),
                eur(amount),
                note,
                user,
            )
        })
        .collect();

    let closed_today: Option<(Decimal, Decimal, String)> = sqlx::query_as(
        "SELECT c.counted, c.counted - c.expected, u.display_name FROM register_closings c
         JOIN users u ON u.id = c.user_id
         WHERE c.register_id = $1 AND c.day = (now() AT TIME ZONE 'Europe/Zagreb')::date",
    )
    .bind(s.register_id)
    .fetch_optional(&state.pool)
    .await?;

    let can_payout = s.role.can_view_reports() || s.role.can_sell();
    let print_html = super::print::buttons_for_register(&state, &s).await?;
    super::html(RegisterPage {
        s,
        active: "register",
        register_name,
        over_max: cash_max > Decimal::ZERO && cash > cash_max,
        cash_max: eur(cash_max),
        cash: eur(cash),
        cash_raw: format!("{cash:.2}"),
        manual,
        float_input: format!("{float_amount:.2}").replace('.', ","),
        float_amount: eur(float_amount),
        cash_sales_today: eur(cash_sales_today),
        cash_in_today: eur(cash_in_today),
        cash_out_today: eur(cash_out_today),
        today_by_payment,
        today_total: eur(today_total),
        today_count,
        vouchers_today,
        tips_today,
        days,
        month,
        month_label,
        prev_month,
        next_month,
        month_total: eur(month_total),
        month_cash: eur(month_cash),
        month_card: eur(month_card),
        movements,
        can_payout,
        print_html,
        closed_today: closed_today.map(|(c, d, by)| (eur(c), eur(d), by)),
    })
}

const HR_MONTHS: [&str; 12] = ["siječanj", "veljača", "ožujak", "travanj", "svibanj", "lipanj", "srpanj", "kolovoz", "rujan", "listopad", "studeni", "prosinac"];
const HR_WEEKDAYS: [&str; 7] = ["pon", "uto", "sri", "čet", "pet", "sub", "ned"];

fn movement_label(kind: &str) -> &'static str {
    match kind {
        "opening_float" => "Polog",
        "cash_in" => "Uplata u blagajnu",
        "cash_out" => "Isplata iz blagajne",
        "payout" => "Predaja utrška",
        _ => "?",
    }
}

#[derive(Deserialize)]
pub struct CloseForm {
    pub counted: String,
    #[serde(default)]
    pub note: String,
}

/// Day close: record the counted drawer against the expected amount.
pub async fn close_day(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CloseForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let counted: Decimal = f
        .counted
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravan iznos.".into()))?;
    if counted < Decimal::ZERO {
        return Err(AppError::Bad("Iznos ne može biti negativan.".into()));
    }
    let expected = current_cash(&state.pool, s.register_id).await?;
    sqlx::query(
        "INSERT INTO register_closings (register_id, day, expected, counted, note, user_id)
         VALUES ($1, (now() AT TIME ZONE 'Europe/Zagreb')::date, $2, $3, $4, $5)
         ON CONFLICT (register_id, day) DO UPDATE SET expected = $2, counted = $3, note = $4, user_id = $5, created_at = now()",
    )
    .bind(s.register_id)
    .bind(expected)
    .bind(counted)
    .bind(f.note.trim())
    .bind(s.sub)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/register"))
}

/// Today's takings by payment method (voucher part excluded — it is not
/// money in this drawer), the invoice total (promet, voucher part included),
/// and the voucher rows: redeemed on invoices, sold for cash/card.
pub async fn today_breakdown(
    pool: &PgPool,
    register_id: i64,
) -> AppResult<(Vec<(String, String, i64)>, Decimal, Vec<(String, String, i64)>)> {
    let rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>, Option<Decimal>, i64)> = sqlx::query_as(
        "SELECT payment_method, SUM(total - voucher_amount), SUM(total), COUNT(*) FROM invoices
         WHERE register_id = $1
           AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date
         GROUP BY payment_method ORDER BY payment_method",
    )
    .bind(register_id)
    .fetch_all(pool)
    .await?;
    let today_total: Decimal = rows.iter().filter_map(|r| r.2).sum();
    let by_payment = rows
        .into_iter()
        .map(|(p, net, _, n)| (p.label().to_string(), eur(net.unwrap_or_default()), n))
        .collect();
    let (redeemed, redeemed_n): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(voucher_amount), COUNT(*) FROM invoices
         WHERE register_id = $1 AND voucher_amount <> 0
           AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date",
    )
    .bind(register_id)
    .fetch_one(pool)
    .await?;
    let sold: Vec<(Option<crate::domain::PaymentMethod>, Option<Decimal>, i64)> = sqlx::query_as(
        "SELECT payment_method, SUM(face_value), COUNT(*) FROM vouchers
         WHERE sold_register_id = $1 AND status <> 'void'
           AND (sold_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date
         GROUP BY 1 ORDER BY 1",
    )
    .bind(register_id)
    .fetch_all(pool)
    .await?;
    let mut vouchers = vec![];
    if redeemed_n > 0 {
        vouchers.push(("Poklon bon (plaćeno bonom, u prometu)".to_string(), eur(redeemed.unwrap_or_default()), redeemed_n));
    }
    for (p, sum, n) in sold {
        let label = p.map(|p| p.label()).unwrap_or("—");
        vouchers.push((format!("Prodani poklon bonovi — {label} (nije promet)"), eur(sum.unwrap_or_default()), n));
    }
    Ok((by_payment, today_total, vouchers))
}

#[derive(Deserialize)]
pub struct MovementForm {
    pub kind: String,
    pub amount: String,
    #[serde(default)]
    pub note: String,
}

pub async fn add_movement(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<MovementForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let amount: Decimal = f
        .amount
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravan iznos.".into()))?;
    if amount <= Decimal::ZERO {
        return Err(AppError::Bad("Iznos mora biti veći od nule.".into()));
    }
    if !matches!(f.kind.as_str(), "opening_float" | "cash_in" | "cash_out" | "payout") {
        return Err(AppError::Bad("Nepoznata vrsta knjiženja.".into()));
    }
    sqlx::query(
        "INSERT INTO register_movements (register_id, user_id, kind, amount, note)
         VALUES ($1, $2, $3::movement_kind, $4, $5)",
    )
    .bind(s.register_id)
    .bind(s.sub)
    .bind(&f.kind)
    .bind(amount)
    .bind(f.note.trim())
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/register"))
}

#[derive(Deserialize)]
pub struct FloatForm {
    pub amount: String,
}

/// Set the standing polog (automatic mode) — the amount that stays in the
/// drawer every day.
pub async fn set_float(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<FloatForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let amount: Decimal = f
        .amount
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravan iznos.".into()))?;
    if amount < Decimal::ZERO {
        return Err(AppError::Bad("Polog ne može biti negativan.".into()));
    }
    sqlx::query("UPDATE registers SET float_amount = $2 WHERE id = $1")
        .bind(s.register_id)
        .bind(amount)
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/register"))
}
