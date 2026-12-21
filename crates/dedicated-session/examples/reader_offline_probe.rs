use aixkom_dedicated_session::{
    offline,
    session::roi_reader::{DedicatedRoi, SubmissionError},
};
use serde_json::json;
fn main() {
    let a = std::env::args().skip(1).collect::<Vec<_>>();
    let result = (|| {
        offline::probe_with(
            std::path::Path::new(&a[0]),
            a[1].parse()?,
            a[2].parse()?,
            |session| {
                session.finish("qianchuan")?;
                let accounts = session.accounts("100001", Some("100001"))?;
                if accounts["accounts_complete"] != true
                    || accounts["accounts"][0]["eligible"] != true
                    || accounts["accounts"][1]["eligible"] != false
                {
                    return Err(format!("native account picker failed: {accounts}").into());
                }
                let products = session.product_view(
                    &[
                        json!({"id":"100001","name":"裤子"}),
                        json!({"id":"100002","name":"白裤"}),
                    ],
                    Some("100001"),
                )?;
                if products["complete"] != true || products["items"][0]["status"] != "absent" {
                    return Err(format!("native product view failed: {products}").into());
                }
                let roi = DedicatedRoi {
                    session: session.clone(),
                    expected: Some("100001".into()),
                };
                let log = roi.read("200001")?;
                let submitted = roi.submit("100001", "200001", "1.00", "2.00");
                let state = match submitted {
                    Ok(()) => "updated",
                    Err(SubmissionError::Unknown) => "unknown",
                    Err(SubmissionError::NotSubmitted(e)) => {
                        return Err(format!("native roi not submitted: {e}").into());
                    }
                };
                if state != "updated" {
                    return Err("native roi receipt was not verified".into());
                }
                Ok(
                    json!({"accounts":accounts,"product_view":products,"roi_before":log,"roi_submit":state}),
                )
            },
        )
    })();
    match result {
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}
