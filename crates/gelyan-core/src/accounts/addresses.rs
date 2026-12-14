//! Address book (spec §3): at most 20 addresses, one default billing and one default shipping
//! address (partial unique indexes), defaults switched in one transaction.

use std::collections::BTreeMap;

use gelyan_types::order::Address;
use serde::Serialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{AccountError, AccountsService, MAX_ADDRESSES, opt_trim};

/// One saved address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedAddress {
    pub id: Uuid,
    #[serde(flatten)]
    pub address: Address,
    pub is_default_billing: bool,
    pub is_default_shipping: bool,
}

/// Default flags requested with a create or update.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultFlags {
    pub billing: bool,
    pub shipping: bool,
}

type Row = (
    Uuid,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    String,
    Option<String>,
    bool,
    bool,
);

macro_rules! address_columns {
    () => {
        "id, first_name, last_name, company, street_line1, street_line2, city, region, postcode,
         country_code::text, phone, is_default_bill, is_default_ship"
    };
}

fn from_row(r: Row) -> SavedAddress {
    SavedAddress {
        id: r.0,
        address: Address {
            first_name: r.1,
            last_name: r.2,
            company: r.3,
            street_line1: r.4,
            street_line2: r.5,
            city: r.6,
            region: r.7,
            postcode: r.8,
            country_code: r.9,
            phone: r.10,
        },
        is_default_billing: r.11,
        is_default_shipping: r.12,
    }
}

/// Trimmed, length-bounded copy of an address, or the list of invalid fields.
pub fn clean_address(input: &Address) -> Result<Address, AccountError> {
    let mut fields = BTreeMap::new();
    let mut required = |key: &str, value: &str, max: usize| -> String {
        let v = value.trim();
        if v.is_empty() {
            fields.insert(key.to_owned(), vec!["must not be empty".to_owned()]);
        } else if v.chars().count() > max || v.chars().any(char::is_control) {
            fields.insert(key.to_owned(), vec!["is too long or invalid".to_owned()]);
        }
        v.to_owned()
    };
    let first_name = required("first_name", &input.first_name, 100);
    let last_name = required("last_name", &input.last_name, 100);
    let street_line1 = required("street_line1", &input.street_line1, 200);
    let city = required("city", &input.city, 100);
    let postcode = required("postcode", &input.postcode, 20);
    let country_code = input.country_code.trim().to_ascii_uppercase();
    if country_code.len() != 2 || !country_code.bytes().all(|b| b.is_ascii_uppercase()) {
        fields.insert(
            "country_code".to_owned(),
            vec!["must be a 2-letter ISO 3166-1 country code".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(AccountError::Validation {
            code: "validation_failed",
            fields,
        });
    }
    Ok(Address {
        first_name,
        last_name,
        company: opt_trim(input.company.as_deref(), 200),
        street_line1,
        street_line2: opt_trim(input.street_line2.as_deref(), 200),
        city,
        region: opt_trim(input.region.as_deref(), 100),
        postcode,
        country_code,
        phone: opt_trim(input.phone.as_deref(), 40),
    })
}

fn country_error(err: sqlx::Error) -> AccountError {
    match &err {
        sqlx::Error::Database(db) if db.is_foreign_key_violation() => AccountError::field(
            "validation_failed",
            "country_code",
            "is not a supported country",
        ),
        _ => err.into(),
    }
}

async fn clear_defaults_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
    flags: DefaultFlags,
    except: Uuid,
) -> Result<(), AccountError> {
    if flags.billing {
        sqlx::query(
            "UPDATE customer_addresses SET is_default_bill = FALSE, updated_at = now()
              WHERE customer_id = $1 AND is_default_bill AND id <> $2",
        )
        .bind(customer_id)
        .bind(except)
        .execute(&mut **tx)
        .await?;
    }
    if flags.shipping {
        sqlx::query(
            "UPDATE customer_addresses SET is_default_ship = FALSE, updated_at = now()
              WHERE customer_id = $1 AND is_default_ship AND id <> $2",
        )
        .bind(customer_id)
        .bind(except)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Lock the customer row: serialises address-book writes of one customer (limit and defaults).
async fn lock_customer_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
) -> Result<(), AccountError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM customers WHERE id = $1 AND anonymized_at IS NULL FOR UPDATE",
    )
    .bind(customer_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(AccountError::SessionRequired)?;
    Ok(())
}

/// Insert a cleaned address under the customer lock (`address_limit_reached` beyond 20). The
/// first address becomes the default for both uses.
async fn insert_address_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
    a: &Address,
    flags: DefaultFlags,
) -> Result<Uuid, AccountError> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customer_addresses WHERE customer_id = $1")
            .bind(customer_id)
            .fetch_one(&mut **tx)
            .await?;
    if count >= MAX_ADDRESSES {
        return Err(AccountError::AddressLimitReached);
    }
    let flags = DefaultFlags {
        billing: flags.billing || count == 0,
        shipping: flags.shipping || count == 0,
    };
    let id = Uuid::now_v7();
    clear_defaults_tx(tx, customer_id, flags, id).await?;
    sqlx::query(
        "INSERT INTO customer_addresses (id, customer_id, first_name, last_name, company,
             street_line1, street_line2, city, region, postcode, country_code, phone,
             is_default_bill, is_default_ship)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(id)
    .bind(customer_id)
    .bind(&a.first_name)
    .bind(&a.last_name)
    .bind(&a.company)
    .bind(&a.street_line1)
    .bind(&a.street_line2)
    .bind(&a.city)
    .bind(&a.region)
    .bind(&a.postcode)
    .bind(&a.country_code)
    .bind(&a.phone)
    .bind(flags.billing)
    .bind(flags.shipping)
    .execute(&mut **tx)
    .await
    .map_err(country_error)?;
    Ok(id)
}

impl AccountsService {
    /// The customer's addresses, defaults first.
    pub async fn list_addresses(
        &self,
        customer_id: Uuid,
    ) -> Result<Vec<SavedAddress>, AccountError> {
        let rows: Vec<Row> = sqlx::query_as(concat!(
            "SELECT ",
            address_columns!(),
            " FROM customer_addresses WHERE customer_id = $1
              ORDER BY is_default_ship DESC, is_default_bill DESC, created_at DESC, id"
        ))
        .bind(customer_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(from_row).collect())
    }

    /// One address of the customer (`NotFound` for any other id).
    pub async fn get_address(
        &self,
        customer_id: Uuid,
        address_id: Uuid,
    ) -> Result<SavedAddress, AccountError> {
        let row: Option<Row> = sqlx::query_as(concat!(
            "SELECT ",
            address_columns!(),
            " FROM customer_addresses WHERE customer_id = $1 AND id = $2"
        ))
        .bind(customer_id)
        .bind(address_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(from_row).ok_or(AccountError::NotFound)
    }

    /// Add an address (`address_limit_reached` beyond 20). The first address becomes the
    /// default for both uses.
    ///
    /// Relay points (P1.4b) are never saved: callers pass home or business addresses only.
    pub async fn create_address(
        &self,
        customer_id: Uuid,
        input: &Address,
        flags: DefaultFlags,
    ) -> Result<SavedAddress, AccountError> {
        let a = clean_address(input)?;
        let mut tx = self.pool.begin().await?;
        lock_customer_tx(&mut tx, customer_id).await?;
        let id = insert_address_tx(&mut tx, customer_id, &a, flags).await?;
        tx.commit().await?;
        self.get_address(customer_id, id).await
    }

    /// Replace an address, default flags included: a full update honours an unticked flag
    /// (the customer then has no default of that kind until they pick one). The partial
    /// [`set_default_address`](Self::set_default_address) action only ever adds a default.
    pub async fn update_address(
        &self,
        customer_id: Uuid,
        address_id: Uuid,
        input: &Address,
        flags: DefaultFlags,
    ) -> Result<SavedAddress, AccountError> {
        let a = clean_address(input)?;
        let mut tx = self.pool.begin().await?;
        lock_customer_tx(&mut tx, customer_id).await?;
        clear_defaults_tx(&mut tx, customer_id, flags, address_id).await?;
        let done = sqlx::query(
            "UPDATE customer_addresses SET first_name = $3, last_name = $4, company = $5,
                    street_line1 = $6, street_line2 = $7, city = $8, region = $9, postcode = $10,
                    country_code = $11, phone = $12,
                    is_default_bill = $13, is_default_ship = $14, updated_at = now()
              WHERE id = $1 AND customer_id = $2",
        )
        .bind(address_id)
        .bind(customer_id)
        .bind(&a.first_name)
        .bind(&a.last_name)
        .bind(&a.company)
        .bind(&a.street_line1)
        .bind(&a.street_line2)
        .bind(&a.city)
        .bind(&a.region)
        .bind(&a.postcode)
        .bind(&a.country_code)
        .bind(&a.phone)
        .bind(flags.billing)
        .bind(flags.shipping)
        .execute(&mut *tx)
        .await
        .map_err(country_error)?;
        if done.rows_affected() == 0 {
            return Err(AccountError::NotFound);
        }
        tx.commit().await?;
        self.get_address(customer_id, address_id).await
    }

    /// Make an address the default billing and/or shipping address, in one transaction.
    pub async fn set_default_address(
        &self,
        customer_id: Uuid,
        address_id: Uuid,
        flags: DefaultFlags,
    ) -> Result<SavedAddress, AccountError> {
        let mut tx = self.pool.begin().await?;
        lock_customer_tx(&mut tx, customer_id).await?;
        clear_defaults_tx(&mut tx, customer_id, flags, address_id).await?;
        let done = sqlx::query(
            "UPDATE customer_addresses
                SET is_default_bill = is_default_bill OR $3,
                    is_default_ship = is_default_ship OR $4, updated_at = now()
              WHERE id = $1 AND customer_id = $2",
        )
        .bind(address_id)
        .bind(customer_id)
        .bind(flags.billing)
        .bind(flags.shipping)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(AccountError::NotFound);
        }
        tx.commit().await?;
        self.get_address(customer_id, address_id).await
    }

    /// Delete an address. A removed default passes to the most recent remaining address.
    pub async fn delete_address(
        &self,
        customer_id: Uuid,
        address_id: Uuid,
    ) -> Result<(), AccountError> {
        let mut tx = self.pool.begin().await?;
        lock_customer_tx(&mut tx, customer_id).await?;
        let removed: Option<(bool, bool)> = sqlx::query_as(
            "DELETE FROM customer_addresses WHERE id = $1 AND customer_id = $2
             RETURNING is_default_bill, is_default_ship",
        )
        .bind(address_id)
        .bind(customer_id)
        .fetch_optional(&mut *tx)
        .await?;
        let (bill, ship) = removed.ok_or(AccountError::NotFound)?;
        if bill || ship {
            sqlx::query(
                "UPDATE customer_addresses
                    SET is_default_bill = is_default_bill OR $2,
                        is_default_ship = is_default_ship OR $3, updated_at = now()
                  WHERE id = (SELECT id FROM customer_addresses WHERE customer_id = $1
                               ORDER BY created_at DESC, id DESC LIMIT 1)",
            )
            .bind(customer_id)
            .bind(bill)
            .bind(ship)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Save a checkout address when the signed-in customer asked for it, unless the very same
    /// address (every field, compared trimmed and case-insensitively) is already in the book or
    /// the book is full (checkout never fails for this). The look-up and the insert run under
    /// the customer lock, so two checkouts cannot save the same address twice.
    pub async fn save_checkout_address(
        &self,
        customer_id: Uuid,
        input: &Address,
    ) -> Result<Option<Uuid>, AccountError> {
        let Ok(a) = clean_address(input) else {
            return Ok(None);
        };
        let mut tx = self.pool.begin().await?;
        lock_customer_tx(&mut tx, customer_id).await?;
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM customer_addresses
              WHERE customer_id = $1
                AND LOWER(first_name) = LOWER($2) AND LOWER(last_name) = LOWER($3)
                AND LOWER(COALESCE(company, '')) = LOWER(COALESCE($4, ''))
                AND LOWER(street_line1) = LOWER($5)
                AND LOWER(COALESCE(street_line2, '')) = LOWER(COALESCE($6, ''))
                AND LOWER(city) = LOWER($7)
                AND LOWER(COALESCE(region, '')) = LOWER(COALESCE($8, ''))
                AND UPPER(postcode) = UPPER($9) AND country_code = $10
                AND COALESCE(phone, '') = COALESCE($11, '')
              ORDER BY created_at, id LIMIT 1",
        )
        .bind(customer_id)
        .bind(&a.first_name)
        .bind(&a.last_name)
        .bind(&a.company)
        .bind(&a.street_line1)
        .bind(&a.street_line2)
        .bind(&a.city)
        .bind(&a.region)
        .bind(&a.postcode)
        .bind(&a.country_code)
        .bind(&a.phone)
        .fetch_optional(&mut *tx)
        .await?;
        if existing.is_some() {
            return Ok(existing);
        }
        match insert_address_tx(&mut tx, customer_id, &a, DefaultFlags::default()).await {
            Ok(id) => {
                tx.commit().await?;
                Ok(Some(id))
            }
            Err(AccountError::AddressLimitReached | AccountError::Validation { .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }
}
