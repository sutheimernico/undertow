//! undertow: an incremental SQL engine.
//!
//! ```
//! let mut db = undertow::Engine::new();
//! db.execute("CREATE TABLE sales (id INT PRIMARY KEY, region TEXT, amount DECIMAL(10,2))").unwrap();
//! db.execute("CREATE VIEW totals AS SELECT region, sum(amount) AS total FROM sales GROUP BY region").unwrap();
//! db.execute("INSERT INTO sales VALUES (1, 'north', 10.50), (2, 'north', 4.50)").unwrap();
//! db.execute("DELETE FROM sales WHERE id = 1").unwrap();
//! let rows = db.view("totals").unwrap().rows();
//! assert_eq!(rows.len(), 1);
//! ```
//!
//! SQL text goes through [`sql`] (lexer, parser), [`binder`] (names, types), [`optimise`] and [`lower`], which builds
//! the dataflow in [`flow`]. From then on only changes run through the operators.

pub mod batch;
pub mod binder;
pub mod codec;
pub mod engine;
pub mod error;
pub mod expr;
pub mod flow;
pub mod lower;
pub mod optimise;
pub mod plan;
pub mod sql;
pub mod store;
pub mod types;

pub use engine::{Engine, Outcome, Table, View};
pub use error::{Error, ErrorKind, Result, Span};
pub use types::{Datum, Type, Value};
