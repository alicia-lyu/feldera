//! Placeholder payloads, for tests that set only the columns they care about
//! and leave the rest to `..placeholder::part()` and its siblings. Every
//! placeholder is the column type's zero. No experiment stores one: Q14's base
//! tables carry all of MI_P's columns.

use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    LineitemByPartkeySuppkeyOrderkeyLinenumberPayload, PartByPartkeyPayload,
    PartsuppByPartkeySuppkeyPayload,
};

fn string() -> SqlString {
    SqlString::from("")
}

fn decimal<const P: usize>() -> SqlDecimal<P, 2> {
    SqlDecimal::new(0, 2).expect("zero fits every precision")
}

/// A `Part` payload of placeholders.
pub fn part() -> PartByPartkeyPayload {
    PartByPartkeyPayload {
        p_name: string(),
        p_mfgr: string(),
        p_brand: string(),
        p_type: string(),
        p_size: 0,
        p_container: string(),
    }
}

/// A `Partsupp` payload of placeholders.
pub fn partsupp() -> PartsuppByPartkeySuppkeyPayload {
    PartsuppByPartkeySuppkeyPayload {
        ps_availqty: 0,
        ps_supplycost: decimal(),
    }
}

/// A `Lineitem` payload of placeholders.
pub fn lineitem() -> LineitemByPartkeySuppkeyOrderkeyLinenumberPayload {
    LineitemByPartkeySuppkeyOrderkeyLinenumberPayload {
        l_quantity: decimal(),
        l_extendedprice: decimal(),
        l_discount: decimal(),
        l_shipdate: Date::from_days(0),
        l_shipinstruct: string(),
        l_shipmode: string(),
    }
}
