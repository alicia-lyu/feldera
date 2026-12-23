//! Tests of `Reference::evaluate_q21`, the oracle of `V21`. It does not depend on either build's
//! circuits.

use super::*;

fn order(key: i64, customer_key: i64, status: &str) -> Order {
    Order {
        key,
        customer_key,
        status: status.to_owned(),
        ..Order::sample()
    }
}

/// A line of order `order_key` from supplier `supplier_key`, late if `late`.
fn line(order_key: i64, number: i32, supplier_key: i64, late: bool) -> Line {
    Line {
        order_key,
        number,
        supplier_key,
        commit_date: "1996-02-12".to_owned(),
        receipt_date: if late { "1996-03-18" } else { "1996-02-01" }.to_owned(),
        ..Line::sample()
    }
}

fn supplier(key: i64, nation_key: i64) -> Supplier {
    Supplier {
        key,
        nation_key,
        name: format!("S{key}"),
        ..Supplier::sample()
    }
}

fn nation(key: i64, name: &str) -> Nation {
    Nation {
        key,
        name: name.to_owned(),
        ..Nation::sample()
    }
}

fn reference(orders: Vec<Order>, lines: Vec<Line>, suppliers: Vec<Supplier>) -> Reference {
    let mut state = Reference::default();
    state.nations.insert(5, nation(5, "BRAZIL"));
    for order in orders {
        state.orders.insert(order.key, order);
    }
    for line in lines {
        state.lines.insert((line.order_key, line.number), line);
    }
    for supplier in suppliers {
        state.suppliers.insert(supplier.key, supplier);
    }
    state
}

fn row(order_key: i64, number: i32, supplier: &str) -> Q21Row {
    Q21Row {
        customer_key: 1,
        order_key,
        line_number: number,
        supplier_name: supplier.to_owned(),
        nation_name: "BRAZIL".to_owned(),
    }
}

#[test]
fn the_only_late_supplier_of_a_fulfilled_order_has_its_late_line_in_the_view() {
    let state = reference(
        vec![order(10, 1, "F")],
        vec![line(10, 1, 1, true), line(10, 2, 2, false)],
        vec![supplier(1, 5), supplier(2, 5)],
    );
    assert_eq!(
        state.evaluate_q21(),
        BTreeMap::from([(row(10, 1, "S1"), 1)])
    );
}

#[test]
fn an_order_with_one_supplier_a_second_late_supplier_or_another_status_has_no_row() {
    let suppliers = vec![supplier(1, 5), supplier(2, 5)];
    let alone = reference(
        vec![order(10, 1, "F")],
        vec![line(10, 1, 1, true), line(10, 2, 1, false)],
        suppliers.clone(),
    );
    assert!(alone.evaluate_q21().is_empty());
    let both_late = reference(
        vec![order(10, 1, "F")],
        vec![line(10, 1, 1, true), line(10, 2, 2, true)],
        suppliers.clone(),
    );
    assert!(both_late.evaluate_q21().is_empty());
    let open = reference(
        vec![order(10, 1, "O")],
        vec![line(10, 1, 1, true), line(10, 2, 2, false)],
        suppliers,
    );
    assert!(open.evaluate_q21().is_empty());
}

#[test]
fn a_line_of_an_unknown_supplier_counts_for_the_others_and_has_no_row() {
    let state = reference(
        vec![order(10, 1, "F")],
        vec![line(10, 1, 1, true), line(10, 2, 9, false)],
        vec![supplier(1, 5)],
    );
    assert_eq!(
        state.evaluate_q21(),
        BTreeMap::from([(row(10, 1, "S1"), 1)])
    );
    // A late line of the unknown supplier makes the order fail for supplier 1.
    let late = reference(
        vec![order(10, 1, "F")],
        vec![line(10, 1, 1, true), line(10, 2, 9, true)],
        vec![supplier(1, 5)],
    );
    assert!(late.evaluate_q21().is_empty());
}

#[test]
fn a_supplier_in_an_unknown_nation_and_lines_without_an_order_have_no_row() {
    let state = reference(
        vec![order(10, 1, "F")],
        vec![
            line(10, 1, 1, true),
            line(10, 2, 2, false),
            line(11, 1, 1, true),
            line(11, 2, 2, false),
        ],
        vec![supplier(1, 6), supplier(2, 5)],
    );
    assert!(state.evaluate_q21().is_empty());
}
