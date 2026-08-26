use askama::Template;
use axum::extract::State;
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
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
    let (manual, float_amount, net_all, float_booked, cash_sales, voucher_cash): (bool, Decimal, Decimal, Decimal, Decimal, Decimal) =
        sqlx::query_as(
            "SELECT o.register_manual, r.float_amount,
                    COALESCE((SELECT SUM(CASE WHEN kind IN ('cash_out','payout') THEN -amount ELSE amount END)
                              FROM register_movements WHERE register_id = r.id
                                AND (created_at AT TIME ZONE 'Europe/Zagreb')::date
                                  = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0),
                    COALESCE((SELECT SUM(amount) FROM register_movements
                              WHERE register_id = r.id AND kind = 'opening_float'
                                AND (created_at AT TIME ZONE 'Europe/Zagreb')::date
                                  = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0),
                    COALESCE((SELECT SUM(total - voucher_amount) FROM invoices
                              WHERE register_id = r.id AND payment_method = 'cash'
                                AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date
                                  = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0),
                    -- poklon bonovi prodani za gotovinu: novac je u ladici, nije promet
                    COALESCE((SELECT SUM(face_value) FROM vouchers
                              WHERE sold_register_id = r.id AND payment_method = 'cash' AND status <> 'void'
                                AND (sold_at AT TIME ZONE 'Europe/Zagreb')::date
                                  = (now() AT TIME ZONE 'Europe/Zagreb')::date), 0)
             FROM registers r JOIN offices o ON o.id = r.office_id
             WHERE r.id = $1",
        )
        .bind(register_id)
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

#[derive(Template)]
#[template(path = "pages/register.html")]
struct RegisterPage {
    s: Session,
    active: &'static str,
    cash: String,
    /// Blagajnički maksimum exceeded — deposit the surplus.
    over_max: bool,
    cash_max: String,
    /// Office keeps the manual knjiženje journal instead of the automatic
    /// daily cycle (offices.register_manual).
    manual: bool,
    /// Standing polog (automatic mode) — stays in the drawer every day.
    float_amount: String,
    /// Same value formatted for the edit input: comma decimal, no grouping.
    float_input: String,
    today_by_payment: Vec<(String, String, i64)>,
    today_total: String,
    /// Poklon bonovi danas: iskorišteni (u računima) i prodani (izvan prometa).
    vouchers_today: Vec<(String, String, i64)>,
    /// Napojnice danas (izvan utrška): (način, iznos).
    tips_today: Vec<(String, String)>,
    /// Dan po dan: (datum, polog, utržak u gotovini, ukupno u blagajni).
    days: Vec<(String, String, String, String)>,
    movements: Vec<(String, String, String, String, String)>, // when, kind, amount, note, user
    can_payout: bool,
    print_html: String,
}

pub async fn state(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    let cash = current_cash(&state.pool, s.register_id).await?;
    let (cash_max,): (Decimal,) =
        sqlx::query_as("SELECT cash_max FROM companies WHERE id = $1")
            .bind(s.company_id)
            .fetch_one(&state.pool)
            .await?;
    let (manual, float_amount): (bool, Decimal) = sqlx::query_as(
        "SELECT o.register_manual, r.float_amount
         FROM registers r JOIN offices o ON o.id = r.office_id WHERE r.id = $1",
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

    let (today_by_payment, today_total, vouchers_today) = today_breakdown(&state.pool, s.register_id).await?;

    // Dnevnik blagajne po (zagrebačkom) danu. Booked polog and the other
    // movements come decomposed so both modes can price the day: manual days
    // end at booked polog + other movements + cash sales, automatic days at
    // the standing float + other movements + cash sales.
    let day_rows: Vec<(chrono::NaiveDate, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT d, COALESCE(m.polog, 0), COALESCE(m.net_other, 0), COALESCE(i.cash, 0)
         FROM (SELECT (created_at AT TIME ZONE 'Europe/Zagreb')::date AS d,
                      COALESCE(SUM(amount) FILTER (WHERE kind = 'opening_float'), 0) AS polog,
                      COALESCE(SUM(CASE WHEN kind IN ('cash_out','payout') THEN -amount
                                        WHEN kind = 'cash_in' THEN amount ELSE 0 END), 0) AS net_other
               FROM register_movements WHERE register_id = $1 GROUP BY 1) m
         FULL JOIN (SELECT d, SUM(cash) AS cash FROM (
                        SELECT (issued_at AT TIME ZONE 'Europe/Zagreb')::date AS d, SUM(total - voucher_amount) AS cash
                        FROM invoices WHERE register_id = $1 AND payment_method = 'cash' GROUP BY 1
                      UNION ALL
                        SELECT (sold_at AT TIME ZONE 'Europe/Zagreb')::date AS d, SUM(face_value) AS cash
                        FROM vouchers WHERE sold_register_id = $1 AND payment_method = 'cash' AND status <> 'void' GROUP BY 1
                    ) x GROUP BY d) i USING (d)
         ORDER BY d DESC LIMIT 31",
    )
    .bind(s.register_id)
    .fetch_all(&state.pool)
    .await?;
    let days = day_rows
        .into_iter()
        .map(|(d, polog_booked, net_other, cash_day)| {
            let polog = if manual { polog_booked } else { float_amount };
            (
                d.format("%d.%m.%Y").to_string(),
                eur(polog),
                eur(cash_day),
                eur(polog + net_other + cash_day),
            )
        })
        .collect();

    let movements: Vec<(chrono::DateTime<chrono::Utc>, String, Decimal, String, String)> =
        sqlx::query_as(
            "SELECT m.created_at, m.kind::text, m.amount, m.note, u.display_name
             FROM register_movements m JOIN users u ON u.id = m.user_id
             WHERE m.register_id = $1 ORDER BY m.id DESC LIMIT 30",
        )
        .bind(s.register_id)
        .fetch_all(&state.pool)
        .await?;
    let movements = movements
        .into_iter()
        .map(|(at, kind, amount, note, user)| {
            let kind_hr = match kind.as_str() {
                "opening_float" => "Polog",
                "cash_in" => "Uplata",
                "cash_out" => "Isplata",
                "payout" => "Predaja utrška",
                _ => "?",
            };
            (
                at.with_timezone(&Zagreb).format("%d.%m. %H:%M").to_string(),
                kind_hr.to_string(),
                eur(amount),
                note,
                user,
            )
        })
        .collect();

    let can_payout = s.role.can_view_reports() || s.role.can_sell();
    let print_html = super::print::buttons_for_register(&state, &s).await?;
    super::html(RegisterPage {
        s,
        active: "register",
        over_max: cash_max > Decimal::ZERO && cash > cash_max,
        cash_max: eur(cash_max),
        cash: eur(cash),
        manual,
        float_input: format!("{float_amount:.2}").replace('.', ","),
        float_amount: eur(float_amount),
        today_by_payment,
        today_total: eur(today_total),
        vouchers_today,
        tips_today,
        days,
        movements,
        can_payout,
        print_html,
    })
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
