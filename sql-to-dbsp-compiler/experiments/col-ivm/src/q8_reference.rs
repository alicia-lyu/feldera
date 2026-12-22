//! Tests of `Reference::evaluate_q8`, the oracle of `V8`. It does not depend on either build's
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

fn part(key: i64, part_type: &str) -> Part {
    Part {
        key,
        part_type: part_type.to_owned(),
        ..Part::sample()
    }
}

fn customer(key: i64, nation_key: i64) -> Customer {
    Customer {
        key,
        nation_key,
        ..Customer::sample()
    }
}

fn order(key: i64, customer_key: i64, date: &str) -> Order {
    Order {
        key,
        customer_key,
        date: date.to_owned(),
        ..Order::sample()
    }
}

fn line(order_key: i64, number: i32, supplier_key: i64, part_key: i64) -> Line {
    Line {
        order_key,
        number,
        supplier_key,
        part_key,
        ..Line::sample()
    }
}

/// A reference with customer 1 in nation 15 (MOROCCO, region 0 AFRICA), suppliers 7706 (nation
/// 15) and 7707 (nation 16, MOZAMBIQUE, region 1 AMERICA), parts 1 and 2, and the given orders.
fn reference(orders: Vec<Order>, lines: Vec<Line>) -> Reference {
    let mut state = Reference::default();
    state.regions.insert(0, region(0, "AFRICA"));
    state.regions.insert(1, region(1, "AMERICA"));
    state.nations.insert(15, nation(15, "MOROCCO", 0));
    state.nations.insert(16, nation(16, "MOZAMBIQUE", 1));
    state.suppliers.insert(7706, supplier(7706, 15));
    state.suppliers.insert(7707, supplier(7707, 16));
    state.parts.insert(1, part(1, "STEEL"));
    state.parts.insert(2, part(2, "BRASS"));
    state.customers.insert(1, customer(1, 15));
    for order in orders {
        state.orders.insert(order.key, order);
    }
    for line in lines {
        state.lines.insert((line.order_key, line.number), line);
    }
    state
}

#[test]
fn a_line_names_the_part_type_the_customers_region_and_the_suppliers_nation() {
    let state = reference(vec![order(7, 1, "1995-03-10")], vec![line(7, 1, 7707, 2)]);
    let expected = Q8Row {
        customer_key: 1,
        order_key: 7,
        line_number: 1,
        order_date: "1995-03-10".to_owned(),
        price_cents: Line::sample().price_cents,
        discount_hundredths: Line::sample().discount_hundredths,
        part_type: "BRASS".to_owned(),
        region_name: "AFRICA".to_owned(),
        nation_name: "MOZAMBIQUE".to_owned(),
    };
    assert_eq!(state.evaluate_q8(), BTreeMap::from([(expected, 1)]));
}

#[test]
fn the_range_is_on_the_orders_date_and_includes_both_ends() {
    let state = reference(
        vec![
            order(1, 1, "1994-12-31"),
            order(2, 1, "1995-01-01"),
            order(3, 1, "1996-12-31"),
            order(4, 1, "1997-01-01"),
        ],
        vec![
            line(1, 1, 7706, 1),
            line(2, 1, 7706, 1),
            line(3, 1, 7706, 1),
            line(4, 1, 7706, 1),
        ],
    );
    let orders: Vec<_> = state
        .evaluate_q8()
        .into_keys()
        .map(|row| row.order_key)
        .collect();
    assert_eq!(orders, [2, 3]);
}

#[test]
fn a_line_missing_a_table_of_the_join_yields_nothing() {
    let orders = || vec![order(7, 1, "1995-03-10")];
    let lines = || vec![line(7, 1, 7706, 1)];
    assert_eq!(reference(orders(), lines()).evaluate_q8().len(), 1);
    let mut without_customer = reference(orders(), lines());
    without_customer.customers.clear();
    assert!(without_customer.evaluate_q8().is_empty());
    let mut without_supplier = reference(orders(), lines());
    without_supplier.suppliers.clear();
    assert!(without_supplier.evaluate_q8().is_empty());
    let mut without_part = reference(orders(), lines());
    without_part.parts.clear();
    assert!(without_part.evaluate_q8().is_empty());
    let mut without_nation = reference(orders(), lines());
    without_nation.nations.remove(&15);
    assert!(without_nation.evaluate_q8().is_empty());
    let mut without_region = reference(orders(), lines());
    without_region.regions.clear();
    assert!(without_region.evaluate_q8().is_empty());
}

#[test]
fn a_parts_type_change_changes_the_row() {
    let mut state = reference(vec![order(7, 1, "1995-03-10")], vec![line(7, 1, 7706, 1)]);
    state.parts.insert(1, part(1, "TIN"));
    let rows: Vec<_> = state.evaluate_q8().into_keys().collect();
    assert_eq!(rows[0].part_type, "TIN");
}
