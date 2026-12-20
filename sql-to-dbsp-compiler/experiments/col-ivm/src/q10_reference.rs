//! Tests of `Reference::evaluate_q10`, the oracle of `V10`. It does not depend on either
//! build's circuits.

use super::*;

fn nation(key: i64, name: &str) -> Nation {
    Nation {
        key,
        name: name.to_owned(),
        ..Nation::sample()
    }
}

fn customer(key: i64, nation_key: i64, name: &str) -> Customer {
    Customer {
        key,
        nation_key,
        name: name.to_owned(),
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

fn line(order_key: i64, number: i32, return_flag: &str) -> Line {
    Line {
        order_key,
        number,
        return_flag: return_flag.to_owned(),
        ..Line::sample()
    }
}

/// A reference with customer 1 (named ann, in nation 15, MOROCCO), and their order 7.
fn reference(lines: Vec<Line>) -> Reference {
    let mut state = Reference::default();
    state.nations.insert(15, nation(15, "MOROCCO"));
    state.customers.insert(1, customer(1, 15, "ann"));
    state.orders.insert(7, order(7, 1));
    for line in lines {
        state.lines.insert((line.order_key, line.number), line);
    }
    state
}

#[test]
fn a_returned_line_joins_its_order_customer_and_nation() {
    let state = reference(vec![line(7, 1, "R")]);
    let expected = Q10Row {
        customer_key: 1,
        name: "ann".to_owned(),
        balance_cents: Customer::sample().balance_cents,
        address: Customer::sample().address,
        phone: Customer::sample().phone,
        comment: Customer::sample().comment,
        nation_name: "MOROCCO".to_owned(),
        order_key: 7,
        order_date: Order::sample().date,
        line_number: 1,
        price_cents: Line::sample().price_cents,
        discount_hundredths: Line::sample().discount_hundredths,
    };
    assert_eq!(state.evaluate_q10(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn only_returned_lines_count() {
    let state = reference(vec![line(7, 1, "R"), line(7, 2, "N"), line(7, 3, "A")]);
    let rows: Vec<_> = state.evaluate_q10().into_keys().collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].line_number, 1);
}

#[test]
fn a_line_with_no_order_customer_or_nation_yields_nothing() {
    let orphan = reference(vec![line(8, 1, "R")]);
    assert!(orphan.evaluate_q10().is_empty());
    let mut without_customer = reference(vec![line(7, 1, "R")]);
    without_customer.customers.clear();
    assert!(without_customer.evaluate_q10().is_empty());
    let mut without_nation = reference(vec![line(7, 1, "R")]);
    without_nation.nations.clear();
    assert!(without_nation.evaluate_q10().is_empty());
    // A customer in a nation that is not listed has no rows either.
    let mut elsewhere = reference(vec![line(7, 1, "R")]);
    elsewhere.customers.insert(1, customer(1, 99, "ann"));
    assert!(elsewhere.evaluate_q10().is_empty());
}

#[test]
fn a_customers_nation_names_the_row() {
    let mut state = reference(vec![line(7, 1, "R")]);
    state.nations.insert(16, nation(16, "MOZAMBIQUE"));
    state.customers.insert(1, customer(1, 16, "ann"));
    let rows: Vec<_> = state.evaluate_q10().into_keys().collect();
    assert_eq!(rows[0].nation_name, "MOZAMBIQUE");
}
