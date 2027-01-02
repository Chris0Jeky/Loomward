//! Registers new, empty folders as lab roots of one synthetic state folder, for a browser test that then fills
//! them with invented files (scripts/test_app_restore_live.py). Never an owner folder: `lab::register` refuses
//! one that holds anything.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    assert!(args.len() >= 2, "usage: lab_roots STATE ROOT...");
    for root in &args[1..] {
        loomward_service::lab::register(
            args[0].as_ref(),
            root.as_ref(),
            "restore-live",
            "tiny",
            &format!("sha256:{}", "00".repeat(32)),
        )?;
    }
    Ok(())
}
