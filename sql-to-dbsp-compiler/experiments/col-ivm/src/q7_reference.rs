//! Tests of `Reference::evaluate_q7`, the oracle of `V7`. It does not depend on either build's
//! circuits.

use super::*;

fn nation(key: i64, name: &str) -> Nation {
    Nation {
        key,
        name: name.to_owned(),
        ..Nation::sample()
    }
}

fn supplier(key: i64, nation_key: i64) -> Supplier {
    Supplier {
        key,
        nation_key,
        ..Supplier::sample()
    }
}

fn customer(key: i64, nation_key: i64) -> Customer {
    Customer {
        key,
        nation_key,
        ..Customer::sample()
    }
}

fn order(key: i64, customer_key: i64) -> Order {
    Order {
        key,
        customer_key,
        ..Order::sample()
    }
}

fn line(order_key: i64, number: i32, supplier_key: i64, ship_date: &str) -> Line {
    Line {
        order_key,
        number,
        supplier_key,
        ship_date: ship_date.to_owned(),
        ..Line::sample()
    }
}

/// A reference with customer 1 in nation 15 (MOROCCO) and their order 7, and suppliers 7706
/// (nation 15) and 7707 (nation 16, MOZAMBIQUE).
fn reference(lines: Vec<Line>) -> Reference {
    let mut state = Reference::default();
    state.nations.insert(15, nation(15, "MOROCCO"));
    state.nations.insert(16, nation(16, "MOZAMBIQUE"));
    state.suppliers.insert(7706, supplier(7706, 15));
    state.suppliers.insert(7707, supplier(7707, 16));
    state.customers.insert(1, customer(1, 15));
    state.orders.insert(7, order(7, 1));
    for line in lines {
        state.lines.insert((line.order_key, line.number), line);
    }
    state
}

#[test]
fn a_line_names_the_suppliers_and_the_customers_nation_apart() {
    let state = reference(vec![line(7, 1, 7707, "1995-06-17")]);
    let expected = Q7Row {
        customer_key: 1,
        order_key: 7,
        line_number: 1,
        supplier_nation: "MOZAMBIQUE".to_owned(),
        customer_nation: "MOROCCO".to_owned(),
        ship_date: "1995-06-17".to_owned(),
        price_cents: Line::sample().price_cents,
        discount_hundredths: Line::sample().discount_hundredths,
    };
    assert_eq!(state.evaluate_q7(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn the_range_includes_its_first_and_last_day_and_nothing_beside_them() {
    let state = reference(vec![
        line(7, 1, 7706, "1994-12-31"),
        line(7, 2, 7706, "1995-01-01"),
        line(7, 3, 7706, "1996-12-31"),
        line(7, 4, 7706, "1997-01-01"),
    ]);
    let numbers: Vec<_> = state
        .evaluate_q7()
        .into_keys()
        .map(|row| row.line_number)
        .collect();
    assert_eq!(numbers, [2, 3]);
}

#[test]
fn a_line_missing_a_table_of_the_join_yields_nothing() {
    let orphan = reference(vec![line(8, 1, 7706, "1995-06-17")]);
    assert!(orphan.evaluate_q7().is_empty());
    let mut without_customer = reference(vec![line(7, 1, 7706, "1995-06-17")]);
    without_customer.customers.clear();
    assert!(without_customer.evaluate_q7().is_empty());
    let mut without_supplier = reference(vec![line(7, 1, 7706, "1995-06-17")]);
    without_supplier.suppliers.remove(&7706);
    assert!(without_supplier.evaluate_q7().is_empty());
    let mut without_nation = reference(vec![line(7, 1, 7706, "1995-06-17")]);
    without_nation.nations.remove(&15);
    assert!(without_nation.evaluate_q7().is_empty());
}
