//! Tests of `Reference::evaluate_q5`, the oracle of `V5`. It does not depend on either build's
//! circuits.

use super::*;

fn nation(key: i64, name: &str, region_key: i64) -> Nation {
    Nation {
        key,
        name: name.to_owned(),
        region_key,
        ..Nation::sample()
    }
}

fn region(key: i64, name: &str) -> Region {
    Region {
        key,
        name: name.to_owned(),
        ..Region::sample()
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

fn line(order_key: i64, number: i32, supplier_key: i64) -> Line {
    Line {
        order_key,
        number,
        supplier_key,
        ..Line::sample()
    }
}

/// A reference with customer 1 in nation 15 (MOROCCO, region 0 AFRICA) and their order 7, and
/// suppliers 7706 (nation 15) and 7707 (nation 16, MOZAMBIQUE, region 1 AMERICA).
fn reference(lines: Vec<Line>) -> Reference {
    let mut state = Reference::default();
    state.regions.insert(0, region(0, "AFRICA"));
    state.regions.insert(1, region(1, "AMERICA"));
    state.nations.insert(15, nation(15, "MOROCCO", 0));
    state.nations.insert(16, nation(16, "MOZAMBIQUE", 1));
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
fn a_line_of_a_supplier_in_the_customers_nation_joins_nation_and_region() {
    let state = reference(vec![line(7, 1, 7706)]);
    let expected = Q5Row {
        customer_key: 1,
        order_key: 7,
        order_date: Order::sample().date,
        line_number: 1,
        price_cents: Line::sample().price_cents,
        discount_hundredths: Line::sample().discount_hundredths,
        nation_name: "MOROCCO".to_owned(),
        region_name: "AFRICA".to_owned(),
    };
    assert_eq!(state.evaluate_q5(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn only_lines_of_suppliers_in_the_customers_nation_count() {
    let state = reference(vec![line(7, 1, 7706), line(7, 2, 7707), line(7, 3, 7706)]);
    let numbers: Vec<_> = state
        .evaluate_q5()
        .into_keys()
        .map(|row| row.line_number)
        .collect();
    assert_eq!(numbers, [1, 3]);
}

#[test]
fn a_line_missing_a_table_of_the_join_yields_nothing() {
    let orphan = reference(vec![line(8, 1, 7706)]);
    assert!(orphan.evaluate_q5().is_empty());
    let mut without_customer = reference(vec![line(7, 1, 7706)]);
    without_customer.customers.clear();
    assert!(without_customer.evaluate_q5().is_empty());
    let mut without_supplier = reference(vec![line(7, 1, 7706)]);
    without_supplier.suppliers.remove(&7706);
    assert!(without_supplier.evaluate_q5().is_empty());
    let mut without_nation = reference(vec![line(7, 1, 7706)]);
    without_nation.nations.clear();
    assert!(without_nation.evaluate_q5().is_empty());
    let mut without_region = reference(vec![line(7, 1, 7706)]);
    without_region.regions.clear();
    assert!(without_region.evaluate_q5().is_empty());
}

#[test]
fn a_suppliers_move_changes_which_lines_join() {
    let mut state = reference(vec![line(7, 1, 7706)]);
    state.suppliers.insert(7706, supplier(7706, 16));
    assert!(state.evaluate_q5().is_empty());
    // The customer follows the supplier to nation 16, whose region is AMERICA.
    state.customers.insert(1, customer(1, 16));
    let rows: Vec<_> = state.evaluate_q5().into_keys().collect();
    assert_eq!(rows[0].nation_name, "MOZAMBIQUE");
    assert_eq!(rows[0].region_name, "AMERICA");
}
