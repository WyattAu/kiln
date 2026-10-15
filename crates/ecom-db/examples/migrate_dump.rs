//! Diagnostic: print the migration list the `migrate!` macro actually
//! embedded at compile time — count, first/last versions, and any duplicate
//! versions. Exists because a stale or duplicate-version embedded list shows
//! up downstream as "the chain silently stops at version N", which is
//! otherwise indistinguishable from a database problem.

fn main() {
    let migrator = sqlx::migrate!("./migrations");
    let list = &migrator.migrations;
    println!("embedded migration count: {}", list.len());
    println!("first: {} {}", list[0].version, list[0].description);
    println!(
        "last:  {} {}",
        list[list.len() - 1].version,
        list[list.len() - 1].description
    );

    let mut dupes = Vec::new();
    for window in list.windows(2) {
        if window[0].version == window[1].version {
            dupes.push(window[0].version);
        }
    }
    if dupes.is_empty() {
        println!("duplicate versions: none");
    } else {
        println!("DUPLICATE VERSIONS: {dupes:?}");
        for v in &dupes {
            for m in list.iter().filter(|m| m.version == *v) {
                println!("  {v} -> {}", m.description);
            }
        }
    }
}
