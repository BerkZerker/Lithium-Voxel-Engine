//! The demo registry: requests from the command line, lookups, order.

use clap::Parser as _;

use super::*;

#[derive(clap::Parser)]
struct TestCli {
    #[command(flatten)]
    render: RenderArgs,
}

fn parse(flags: &[&str]) -> RenderArgs {
    TestCli::parse_from(std::iter::once("lithium").chain(flags.iter().copied())).render
}

fn request(name: &str, arg: Option<&str>) -> DemoRequest {
    DemoRequest {
        name: name.into(),
        arg: arg.map(Into::into),
    }
}

#[test]
fn demo_names_become_requests_in_the_order_given() {
    let args = parse(&[
        "--demo",
        "fire",
        "--demo",
        "stack=6",
        "--demo",
        "glow",
        "--demo",
        "objects=32",
    ]);
    assert_eq!(
        requests(&args),
        [
            request("fire", None),
            request("stack", Some("6")),
            request("glow", None),
            request("objects", Some("32")),
        ]
    );
    assert!(requests(&parse(&[])).is_empty());
}

/// A game's demo: built at the origin.
struct Chapel;

impl Demo for Chapel {
    fn name(&self) -> &'static str {
        "chapel"
    }
    fn about(&self) -> &'static str {
        "a chapel at the origin"
    }
    fn at_origin(&self) -> bool {
        true
    }
    fn run(&self, _: &mut DemoScene<'_>, _: &DemoCtx<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn the_registry_knows_its_demos() {
    let mut r = DemoRegistry::reference();
    assert_eq!(
        r.names().collect::<Vec<_>>(),
        ["glow", "stack", "drop", "objects", "flotsam"]
    );
    r.register(Box::new(Chapel));
    assert_eq!(
        r.names().collect::<Vec<_>>(),
        ["glow", "stack", "drop", "objects", "flotsam", "chapel"]
    );
    assert!(r.check(&[request("chapel", None)]).is_ok());
    let err = r.check(&[request("fire", None)]).unwrap_err().to_string();
    assert!(err.contains("fire") && err.contains("chapel"), "{err}");
    assert!(r.at_origin(&[request("chapel", None)]));
    assert!(!r.at_origin(&[request("glow", None), request("objects", Some("3"))]));
}

#[test]
fn a_later_registration_replaces_in_place() {
    struct Other;
    impl Demo for Other {
        fn name(&self) -> &'static str {
            "stack"
        }
        fn about(&self) -> &'static str {
            "another stack"
        }
        fn run(&self, _: &mut DemoScene<'_>, _: &DemoCtx<'_>) -> Result<()> {
            Ok(())
        }
    }
    let mut r = DemoRegistry::engine();
    r.register(Box::new(Other));
    assert_eq!(r.demos.len(), 5);
    assert_eq!(r.demos[1].about(), "another stack");
}

#[test]
fn arguments_parse_or_say_what_is_wrong() {
    let args = parse(&[]);
    let ctx = |arg| DemoCtx { args: &args, arg };
    assert_eq!(ctx(Some("6")).parse::<u32>("stack", None).unwrap(), 6);
    assert_eq!(ctx(None).parse::<u32>("stack", Some(3)).unwrap(), 3);
    assert!(ctx(Some("six")).parse::<u32>("stack", None).is_err());
    assert!(ctx(None).parse::<u32>("stack", None).is_err());
}
