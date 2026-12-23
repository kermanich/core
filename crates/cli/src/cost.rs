//! `kermanich cloud price`, `kermanich cloud costs` and `kermanich cloud left`.
use crate::{
    ask, local,
    show::{clean, table},
    unexpected,
};
use clap::Args;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cloud::{AccountBill, CloudReply, CloudRequest, Cost, Left, Place, Price, PriceList},
};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, path::PathBuf};

type Out = Result<(String, u8), Fault>;
#[derive(Args)]
pub struct PriceOf {
    /// Folder of a target with an account, such as targets/prod.
    folder: PathBuf,
    #[arg(long)]
    json: bool,
}
#[derive(Args)]
pub struct Costs {
    /// How many full days, at most 90. Today is never among them: AWS needs up to a day.
    #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(u32).range(1..=90))]
    days: u32,
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub struct LeftIn {
    /// `aws`
    cloud: String,
    #[arg(long)]
    account: String,
    #[arg(long)]
    region: String,
    #[arg(long)]
    json: bool,
}

/// `12.34`, from millionths. Something that costs less than a cent still costs something.
fn dollars(micro: i64) -> String {
    match micro {
        1..5000 => "<0.01".into(),
        m => {
            let cents = (m.unsigned_abs() + 5000) / 10_000;
            format!("{}{}.{:02}", if m < 0 && cents > 0 { "-" } else { "" }, cents / 100, cents % 100)
        }
    }
}
fn sum(l: &[Price]) -> u64 {
    l.iter().filter_map(|p| if let Cost::Month(m) = p.cost { Some(m) } else { None }).sum()
}
pub async fn price(p: PriceOf) -> Out {
    let (target, files) = local::target(&p.folder)?;
    match ask(Request::Cloud(CloudRequest::Price { files, target }), 600.0).await? {
        Reply::Cloud(CloudReply::Price(l)) if p.json => Ok((format!("{:#}\n", price_json(&l)), 0)),
        Reply::Cloud(CloudReply::Price(l)) => Ok((price_text(&l), 0)),
        _ => Err(unexpected()),
    }
}
fn price_json(l: &PriceList) -> Json {
    let one = |p: &Price| {
        let (cost, micro) = match p.cost {
            Cost::Month(m) => ("month", json!(m)),
            Cost::Free => ("free", json!(0)),
            Cost::ByUse => ("by use", Json::Null),
            Cost::Unknown => ("unknown", Json::Null),
        };
        json!({"object": p.object, "cost": cost, "microDollarsAMonth": micro, "note": p.note})
    };
    let all = |l: &[Price]| l.iter().map(one).collect::<Json>();
    json!({"account": l.place.account, "region": l.place.region, "now": all(&l.now), "after": all(&l.after)})
}
fn price_text(l: &PriceList) -> String {
    let mut rows: BTreeMap<&str, [Option<&Price>; 2]> = BTreeMap::new();
    for (i, side) in [&l.now, &l.after].into_iter().enumerate() {
        side.iter().for_each(|p| rows.entry(&p.object).or_default()[i] = Some(p));
    }
    let word = |p: Option<&Price>| match p.map(|p| &p.cost) {
        None => "-".to_owned(),
        Some(Cost::Month(m)) => dollars(*m as i64),
        Some(Cost::Free) => "0.00".into(),
        Some(Cost::ByUse) => "by use".into(),
        Some(Cost::Unknown) => "unknown".into(),
    };
    let mut lines = vec![["a month, in dollars", "now", "after", ""].map(str::to_owned).to_vec()];
    let mut free = 0;
    for (object, p) in &rows {
        if p.iter().flatten().all(|p| p.cost == Cost::Free) {
            free += 1;
            continue;
        }
        let note = p[1].or(p[0]).map(|p| clean(&p.note)).unwrap_or_default();
        lines.push(vec![clean(object), word(p[0]), word(p[1]), note]);
    }
    let least = |l: &[Price]| if l.iter().any(|p| p.cost == Cost::Unknown) { "at least " } else { "" };
    let total = |l: &[Price]| format!("{}{}", least(l), dollars(sum(l) as i64));
    lines.push(vec!["together".into(), total(&l.now), total(&l.after), String::new()]);
    let mut t = format!("aws {} {}\n{}", clean(&l.place.account), clean(&l.place.region), table(&lines));
    if free > 0 {
        t += &format!("{free} more cost nothing themselves.\n");
    }
    t += "Public prices for 730 hours, without taxes, discounts, free amounts and traffic. What AWS does not list or \
          kermanich does not know is `unknown`, and is not in the sum.\n";
    t
}

/// Ends with 2 while something is there, for scripts. 1 is an error, and then nobody knows.
pub async fn left(l: LeftIn) -> Out {
    crate::accounts::aws(&l.cloud, &l.region)?;
    let place = Place { cloud: l.cloud, account: l.account, region: l.region };
    let r = match ask(Request::Cloud(CloudRequest::Left { place: place.clone() }), 600.0).await? {
        Reply::Cloud(CloudReply::Left(r)) => r,
        _ => return Err(unexpected()),
    };
    let code = if r.all.is_empty() { 0 } else { 2 };
    if l.json {
        let all = r.all.iter().map(|(w, o)| json!({"what": w, "object": o})).collect::<Json>();
        return Ok((format!("{:#}\n", json!({"installation": r.installation, "left": all})), code));
    }
    Ok((left_text(&place, &r), code))
}
fn left_text(p: &Place, l: &Left) -> String {
    let (account, region, name) = (clean(&p.account), clean(&p.region), clean(&l.installation));
    if !l.all.is_empty() {
        let row = |(w, o): &(String, Option<String>)| {
            vec![clean(w), o.as_deref().map_or_else(|| "no file stands for it".into(), clean)]
        };
        let (rows, alone) =
            (l.all.iter().map(row).collect::<Vec<_>>(), l.all.iter().filter(|x| x.1.is_none()).count());
        let mut t = format!(
            "Still in {account} {region} with the mark of {name}: {}\n{}What a file stands for goes when you write \
             `retire: true` into its target.yaml and apply that. What holds data asks for a signature, and so do many at \
             once: `kermanich status` shows them.\n",
            l.all.len(),
            table(&rows)
        );
        if alone > 0 {
            t += &format!("kermanich never deletes the other {alone}. A person does that in AWS.\n");
        }
        return t;
    }
    format!(
        "Nothing with the mark of {name} is left in {account} {region}.\n\
         Last snapshots of databases stay on purpose, and cost money. This shows them:\n  aws rds \
         describe-db-snapshots --region {region} --snapshot-type manual --query \
         'DBSnapshots[].DBSnapshotIdentifier'\n\
         Next, the rights:\n  sudo kermanich cloud disconnect aws --account {account} --region {region}\n\
         If `kermanich cloud start` made the members, they go last, with everything that is on them. For each of \
         them, and then for all:\n  aws ec2 modify-instance-attribute --region {region} \
         --no-disable-api-termination --instance-id <its ID>\n  aws cloudformation delete-stack --region {region} \
         --stack-name kermanich-{name}-start\n"
    )
}
pub async fn costs(c: Costs) -> Out {
    let l = match ask(Request::Cloud(CloudRequest::Costs { days: c.days }), 300.0).await? {
        Reply::Cloud(CloudReply::Costs(l)) => l,
        _ => return Err(unexpected()),
    };
    let bad = u8::from(l.iter().any(|a| a.problem.is_some()));
    if !c.json {
        return Ok((l.iter().map(bill).collect::<Vec<_>>().join("\n"), bad));
    }
    let one = |a: &AccountBill| {
        let day = |d: &kermanich_proto::cloud::Day| {
            let s: serde_json::Map<String, Json> =
                d.services.iter().map(|(n, m)| (n.clone(), json!(m))).collect();
            json!({"date": d.date, "estimated": d.estimated, "microDollars": s})
        };
        json!({
            "account": a.place.account, "problem": a.problem.as_ref().map(|p| &p.text),
            "days": a.bill.days.iter().map(day).collect::<Json>(),
        })
    };
    Ok((format!("{:#}\n", l.iter().map(one).collect::<Json>()), bad))
}
fn bill(a: &AccountBill) -> String {
    let head = format!("aws {}\n", clean(&a.place.account));
    if let Some(p) = &a.problem {
        let next = if p.fix.is_empty() { String::new() } else { format!("  next: {}\n", clean(&p.fix)) };
        return format!("{head}  {}\n{next}", clean(&p.text));
    }
    let days = &a.bill.days;
    let mut of: BTreeMap<&str, i64> = BTreeMap::new();
    days.iter().flat_map(|d| &d.services).for_each(|(s, m)| *of.entry(s).or_default() += m);
    let mut of: Vec<(&str, i64)> = of.into_iter().filter(|s| s.1 != 0).collect();
    of.sort_by_key(|s| std::cmp::Reverse(s.1));
    let mut rows = vec![vec!["day".to_owned(), "dollars".into()]];
    rows.extend(days.iter().map(|d| {
        let sum = d.services.iter().map(|s| s.1).sum();
        vec![clean(&d.date), format!("{}{}", dollars(sum), if d.estimated { " (not final)" } else { "" })]
    }));
    rows.push(vec!["together".into(), dollars(of.iter().map(|s| s.1).sum())]);
    let mut by = vec![vec!["service".to_owned(), "dollars".into()]];
    by.extend(of.iter().map(|(s, m)| vec![clean(s), dollars(*m)]));
    format!(
        "{head}{}\n{}The whole account, also what kermanich did not make. Credits are not taken off. AWS asks 0.01 dollars for \
         this answer.\n",
        table(&rows),
        table(&by)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_is_left_is_named_and_an_empty_account_says_what_comes_next() {
        let p = Place { cloud: "aws".into(), account: "123456789012".into(), region: "eu-central-1".into() };
        let some = vec![("arn:a".into(), Some("Bucket/x".into())), ("arn:b".into(), None)];
        let t = left_text(&p, &Left { installation: "prod".into(), all: some });
        assert!(t.contains("Bucket/x") && t.contains("the other 1") && !t.contains("disconnect"), "{t}");
        let t = left_text(&p, &Left { installation: "prod".into(), all: vec![] });
        assert!(t.contains("cloud disconnect aws") && t.contains("kermanich-prod-start"), "{t}");
    }
    #[test]
    fn small_amounts_are_not_nothing() {
        let all = [0, 1, 4999, 5000, 14_016_000, -1_234_567, -1];
        assert_eq!(all.map(dollars), ["0.00", "<0.01", "<0.01", "0.01", "14.02", "-1.23", "0.00"]);
    }
    #[test]
    fn what_is_unknown_is_not_hidden_in_the_sum() {
        let p = |object: &str, cost| Price { object: object.into(), cost, note: String::new() };
        let place =
            Place { cloud: "aws".into(), account: "123456789012".into(), region: "eu-central-1".into() };
        let now = vec![p("a/x", Cost::Month(5_000_000)), p("a/role", Cost::Free)];
        let after =
            vec![p("a/x", Cost::Month(10_000_000)), p("a/new", Cost::Unknown), p("a/role", Cost::Free)];
        let t = price_text(&PriceList { place, now, after });
        let line = |w: &str| {
            t.lines().find(|l| l.starts_with(w)).unwrap_or_else(|| panic!("no {w}: {t}")).to_owned()
        };
        assert!(line("a/x").contains("5.00") && line("a/x").contains("10.00"));
        assert!(line("a/new").contains("unknown") && line("together").contains("at least 10.00"));
        assert!(!t.contains("a/role") && line("1 more").contains("nothing"));
    }
}
