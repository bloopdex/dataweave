use super::*;
use tiberius::numeric::Numeric;
use tiberius::time::{Date, DateTime, DateTime2, Time};

fn d(cell: ColumnData<'static>, ty: &CanonicalType) -> Result<Value> {
    decode(cell, ty, &|| "t.c".into())
}

#[test]
fn numerics_decode_exactly_at_every_scale() {
    let dec = |v: i128, s: u8| {
        d(
            ColumnData::Numeric(Some(Numeric::new_with_scale(v, s))),
            &CanonicalType::Opaque,
        )
        .unwrap()
    };
    assert_eq!(dec(12345, 2).to_text().unwrap(), "123.45");
    assert_eq!(dec(-5, 3).to_text().unwrap(), "-0.005");
    assert_eq!(dec(7, 0).to_text().unwrap(), "7");
    let big = 99999999999999999999999999999999999999i128;
    assert_eq!(
        dec(-big, 10).to_text().unwrap(),
        "-9999999999999999999999999999.9999999999"
    );
}

#[test]
fn sub_microsecond_time_is_an_error_not_rounded() {
    let date = Date::new(738_000);
    let at = |ticks| ColumnData::DateTime2(Some(DateTime2::new(date, Time::new(ticks, 7))));
    assert!(d(at(12_345_670), &CanonicalType::Timestamp).is_ok());
    let e = d(at(12_345_671), &CanonicalType::Timestamp).unwrap_err();
    assert!(e.message.contains("sub-microsecond"), "{}", e.message);
    // time(3): increments of 1 ms.
    let t = d(ColumnData::Time(Some(Time::new(1_500, 3))), &CanonicalType::Time).unwrap();
    assert_eq!(t, Value::Time(1_500_000));
}

#[test]
fn datetime_ticks_read_as_sql_server_shows_them() {
    let ms = |frag| match d(
        ColumnData::DateTime(Some(DateTime::new(0, frag))),
        &CanonicalType::Timestamp,
    )
    .unwrap()
    {
        Value::Timestamp(Bounded::Finite(us)) => calendar::decompose(us).1 / 1000,
        v => panic!("expected a timestamp, got {}", v.type_name()),
    };
    assert_eq!([ms(0), ms(1), ms(2), ms(3), ms(299)], [0, 3, 7, 10, 997]);
}

#[test]
fn dates_count_from_year_one() {
    let v = d(ColumnData::Date(Some(Date::new(0))), &CanonicalType::Date).unwrap();
    assert_eq!(v.to_text().unwrap(), "0001-01-01");
}

#[test]
fn server_messages_lose_row_values() {
    let m = "Violation of PRIMARY KEY constraint 'PK_t'. Cannot insert duplicate key in object 'dbo.t'. \
             The duplicate key value is (secret@example.com).";
    let r = redact(m);
    assert!(!r.contains("secret"), "{r}");
    let r = redact("Conversion failed when converting the nvarchar value 'hunter2' to data type int.");
    assert!(!r.contains("hunter2"), "{r}");
    // Constraint names in double quotes stay: they say which rule failed.
    assert!(redact("conflicted with the CHECK constraint \"positive\".").contains("positive"));
}

#[test]
fn invariants_cannot_smuggle_statements() {
    assert!(invariant_sql("SELECT COUNT_BIG(*) FROM orders WHERE status = 'new'").is_ok());
    assert!(
        invariant_sql("SELECT [delete] FROM t").is_ok(),
        "quoted names are not keywords"
    );
    assert!(
        invariant_sql("SELECT 'drop table x' AS s").is_ok(),
        "string literals are not keywords"
    );
    for bad in [
        "SELECT 1 DROP TABLE orders",
        "SELECT 1 AS a INTO copy FROM orders",
        "SELECT 1; DELETE FROM orders",
        "SELECT 1 -- hidden",
        "SELECT 1 /* x */",
        "UPDATE orders SET x = 1",
        "SELECT 1 EXEC sp_who",
        "SELECT 1 WAITFOR DELAY '00:01'",
    ] {
        assert!(invariant_sql(bad).is_err(), "{bad}");
    }
}

#[test]
fn only_the_fixed_ledger_ddl_and_lock_pass_the_extra_guard() {
    assert!(ddl_guard("IF OBJECT_ID(N'[w].[runs]') IS NULL CREATE TABLE [w].[runs] (x int)").is_ok());
    assert!(ddl_guard("IF SCHEMA_ID(N'w') IS NULL EXEC(N'CREATE SCHEMA [w]')").is_ok());
    assert!(ddl_guard("IF OBJECT_ID(N'x') IS NULL DROP TABLE y").is_err());
    assert!(ddl_guard("IF OBJECT_ID(N'x') IS NULL CREATE TABLE y (a int); DROP TABLE z").is_err());
    assert!(ddl_guard("DROP TABLE x").is_err());
    assert!(ddl_guard("SET IDENTITY_INSERT [dbo].[t] ON").is_ok());
}
