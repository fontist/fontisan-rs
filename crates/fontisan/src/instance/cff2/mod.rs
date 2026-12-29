//! CFF2 static instancing: table parsing, DICT/charstring blend evaluation,
//! static CFF2 assembly and metric/layout resolution.

mod charstring;
mod dict;
mod instancer;
mod table;
mod varstore;

pub(crate) use instancer::instance_tables_cff2;
