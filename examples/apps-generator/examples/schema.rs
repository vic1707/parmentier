// SPDX-License-Identifier: 0BSD
//! Prints the schema of recipes read with `apps`.
fn main() {
    print!(
        "{}",
        parmentier_core::schema::json_schema_with::<(apps_generator::Apps,)>()
    );
}
