//! Finance functions, checked against closed forms, hand-built payment
//! schedules and the identities that tie the functions together.
//! Reference values were worked out separately at 40 digits.

use calx_core::{evaluate, ErrorKind, Value};

fn eval(formula: &str) -> Value {
    evaluate(formula).unwrap_or_else(|e| panic!("{formula}: {e}"))
}

#[track_caller]
fn near(formula: &str, expected: f64) {
    match eval(formula) {
        Value::Number(x) => {
            let slack = 1e-10 * expected.abs().max(1e-3);
            assert!(
                (x - expected).abs() <= slack,
                "{formula} gave {x}, expected {expected}"
            );
        }
        other => panic!("{formula} gave {other:?}, expected {expected}"),
    }
}

#[track_caller]
fn fails(formula: &str, kind: ErrorKind) {
    assert_eq!(eval(formula), Value::Error(kind), "{formula}");
}

#[test]
fn level_payments() {
    near("=PMT(0.05/12,60,-10000)", 188.71233644010934);
    near("=PMT(0.08/12,10,10000)", -1037.0320893591522);
    near("=PMT(0.08/12,10,10000,0,1)", -1030.1643271779658);
    near("=PMT(0.06/12,18*12,0,50000)", -129.08116086799092);
    near("=PMT(0,10,1000)", -100.0);
    // So long a loan that only the interest is ever paid.
    near("=PMT(0.1,100000,1000)", -100.0);
    fails("=PMT(0.1,0,1000)", ErrorKind::Num);
    fails("=PMT(\"x\",1,1000)", ErrorKind::Value);
}

#[test]
fn present_and_future_value() {
    near("=FV(0.1,2,-100)", 210.0);
    near("=FV(0.1,2,-100,0,1)", 231.0);
    near("=FV(0.1,2,0,-100)", 121.0);
    near("=FV(0,12,-50,-100)", 700.0);
    near("=PV(0.1,2,0,121)", -100.0);
    near("=PV(0.1,2,-121)", 210.0);
    near("=PV(0.1,2,-121,0,1)", 231.0);
    near("=PV(0,12,50)", -600.0);
    fails("=PV(-1,2,100)", ErrorKind::Num);
    fails("=FV(1,5000,1)", ErrorKind::Num);
    // Very small rates do not lose precision.
    near("=FV(1E-12,10,-1)", 10.000000000045);
    // Paying the PMT amount leaves nothing owed, and its present value is the loan.
    near("=1+FV(0.07,15,PMT(0.07,15,2500,300,1),2500,1)-300", 1.0);
    near("=PV(0.07,15,PMT(0.07,15,2500))", 2500.0);
}

#[test]
fn number_of_periods() {
    near("=NPER(0.1,0,-100,121)", 2.0);
    near("=NPER(0.05/12,PMT(0.05/12,60,-10000),-10000)", 60.0);
    near("=NPER(0.01,-100,-1000,10000,1)", 59.673865674294625);
    near("=NPER(0,-100,1000)", 10.0);
    // The payment does not even cover the interest.
    fails("=NPER(0.1,-50,1000)", ErrorKind::Num);
    fails("=NPER(0,0,1000)", ErrorKind::Num);
}

#[test]
fn interest_rate_of_a_loan() {
    near("=RATE(2,0,-100,121)", 0.1);
    near("=RATE(48,-200,8000)", 0.007701472488202044);
    near("=RATE(60,PMT(0.05/12,60,-10000),-10000)*12", 0.05);
    near("=RATE(24,PMT(0.02,24,5000,100,1),5000,100,1)", 0.02);
    near("=1+RATE(10,-100,1000)", 1.0);
    // A negative rate, and a poor first guess.
    near("=RATE(10,-90,1000)", -0.01871166542290458);
    near("=RATE(2,0,-100,121,0,50)", 0.1);
    // Money only ever comes in, so no rate balances it.
    fails("=RATE(10,100,1000)", ErrorKind::Num);
    fails("=RATE(0,100,-1000)", ErrorKind::Num);
}

#[test]
fn interest_and_principal_of_one_payment() {
    near("=IPMT(0.1/12,1,36,8000)", -8000.0 * 0.1 / 12.0);
    near("=IPMT(0.1,3,3,8000)", -292.4471299093656);
    near("=IPMT(0.1,2,3,8000,0,1)", -507.5528700906344);
    near("=IPMT(0.1,1,3,8000,0,1)", 0.0);
    fails("=IPMT(0.1,0,3,8000)", ErrorKind::Num);
    fails("=IPMT(0.1,4,3,8000)", ErrorKind::Num);
    near("=PPMT(0.1/12,1,24,2000)", -75.62318600836635);
    near("=PPMT(0.08,10,10,200000)", -27598.053462421376);
    near("=PPMT(0.1,2,3,8000,0,1)", -2416.918429003021);
    near(
        "=IPMT(0.03,7,20,900,50,1)+PPMT(0.03,7,20,900,50,1)-PMT(0.03,20,900,50,1)+1",
        1.0,
    );
    near("=SUM(PPMT(0.1,{1,2,3},3,8000))", -8000.0);
    fails("=PPMT(0.1,4,3,8000)", ErrorKind::Num);
}

#[test]
fn cumulative_interest_and_principal() {
    near("=CUMIPMT(0.09/12,360,125000,13,24,0)", -11135.232130750843);
    near("=CUMIPMT(0.09/12,360,125000,1,1,0)", -937.5);
    near("=CUMIPMT(0.1,3,8000,1,3,1)", -773.4138972809668);
    near("=CUMIPMT(0.1,3,8000,1,1,1)", 0.0);
    near("=CUMPRINC(0.09/12,360,125000,13,24,0)", -934.1071234208983);
    near("=CUMPRINC(0.1,3,8000,2,3,1)", -5075.528700906344);
    near("=CUMPRINC(0.1,3,8000,1,3,1)", -8000.0);
    fails("=CUMIPMT(0,360,125000,1,1,0)", ErrorKind::Num);
    fails("=CUMIPMT(0.1,3,8000,3,2,0)", ErrorKind::Num);
    fails("=CUMPRINC(0.1,3,8000,1,4,0)", ErrorKind::Num);
    fails("=CUMPRINC(0.1,3,8000,1,2,2)", ErrorKind::Num);
}

#[test]
fn evenly_spaced_cash_flows() {
    near("=NPV(0.1,110,121)", 200.0);
    near("=NPV(0.1,{-10000,3000,4200,6800})", 1188.443412335223);
    near("=NPV(0,1,2,3)", 6.0);
    fails("=NPV(-1,1,2)", ErrorKind::Div0);
    near("=IRR({-100,110})", 0.1);
    near("=IRR({-100;0;121})", 0.1);
    near(
        "=IRR({-70000,12000,15000,18000,21000,26000})",
        0.08663094803653161,
    );
    near("=IRR({-70000,12000,15000})", -0.44350694133474056);
    // Two rates balance these flows (10% and 20%): the guess picks one.
    near("=IRR({-100,230,-132},0.09)", 0.1);
    near("=IRR({-100,230,-132},0.21)", 0.2);
    fails("=IRR({100,200})", ErrorKind::Num);
    // Changes of sign, but no rate that balances: x^2 - x + 1 has no real root.
    fails("=IRR({100,-100,100})", ErrorKind::Num);
    near(
        "=MIRR({-120000,39000,30000,21000,37000,46000},0.1,0.12)",
        0.12609413036590514,
    );
    near("=MIRR({-100,0,121},0.1,0.1)", 0.1);
    fails("=MIRR({100,200},0.1,0.1)", ErrorKind::Div0);
}

#[test]
fn dated_cash_flows() {
    // 366 days after 2024-01-01 is 2025-01-01.
    near("=XNPV(0.1,{-100,110},{45292,45657})", 0.0);
    near(
        "=XNPV(0.09,{-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904})",
        2086.6476020315367,
    );
    fails("=XNPV(0.1,{-100,110},{45292})", ErrorKind::Num);
    fails("=XNPV(0.1,{-100,110},{45292,45000})", ErrorKind::Num);
    near("=XIRR({-100,110},{45292,45657})", 0.1);
    near(
        "=XIRR({-10000,2750,4250,3250,2750},{39448,39508,39751,39859,39904},0.1)",
        0.37336253351883153,
    );
    near("=XIRR({-100,50},{45292,45657})", -0.5);
    fails("=XIRR({100,110},{45292,45657})", ErrorKind::Num);
}

#[test]
fn depreciation() {
    near("=SLN(30000,7500,10)", 2250.0);
    near("=SLN(100,200,10)", -10.0);
    fails("=SLN(1,2,0)", ErrorKind::Div0);
    near("=SYD(1000,100,3,1)", 450.0);
    near("=SYD(1000,100,3,3)", 150.0);
    near("=SUM(SYD(30000,7500,10,{1,2,3,4,5,6,7,8,9,10}))", 22500.0);
    fails("=SYD(1000,100,3,4)", ErrorKind::Num);
    // The yearly rate is rounded to three places: 1 - 0.1^(1/6) becomes 0.319.
    near("=DB(1000000,100000,6,1,7)", 1e6 * 0.319 * 7.0 / 12.0);
    near("=DB(1000000,100000,6,2,7)", 259639.41666666666);
    near("=DB(1000000,100000,6,7,7)", 15845.098473848073);
    near("=DB(1000,125,3,2)", 250.0);
    fails("=DB(1000,125,3,4)", ErrorKind::Num);
    near("=DDB(2400,300,10,1)", 480.0);
    near("=DDB(2400,300,10,2,1.5)", 306.0);
    // The last year only goes down to the salvage value.
    near("=DDB(2400,300,10,10)", 22.1225472);
    near("=DDB(1000,900,5,2)", 0.0);
    fails("=DDB(2400,300,10,11)", ErrorKind::Num);
}

#[test]
fn rate_conversions_and_growth() {
    near("=EFFECT(0.1,2)", 0.1025);
    near("=EFFECT(0.0525,4)", 0.05354266737075806);
    fails("=EFFECT(0,4)", ErrorKind::Num);
    near("=NOMINAL(0.1025,2)", 0.1);
    near("=NOMINAL(EFFECT(0.07,12),12)", 0.07);
    fails("=NOMINAL(0.1,0)", ErrorKind::Num);
    near("=PDURATION(0.1,100,121)", 2.0);
    near("=PDURATION(1,1,1024)", 10.0);
    fails("=PDURATION(0,100,121)", ErrorKind::Num);
    near("=RRI(2,100,121)", 0.1);
    near("=RRI(96,10000,11000)", 0.0009933073762913949);
    fails("=RRI(0,100,121)", ErrorKind::Num);
    near("=FVSCHEDULE(100,{0.1,0.2})", 132.0);
    near("=FVSCHEDULE(100,-0.5)", 50.0);
    fails("=FVSCHEDULE(100,1/0)", ErrorKind::Div0);
    near("=ISPMT(0.1,1,4,1000)", -75.0);
    near("=ISPMT(0.1,4,4,1000)", 0.0);
    fails("=ISPMT(0.1,1,0,1000)", ErrorKind::Div0);
}

#[test]
fn fractional_prices() {
    near("=DOLLARDE(1.02,16)", 1.125);
    near("=DOLLARDE(1.1,32)", 1.3125);
    near("=DOLLARDE(-2.3,8)", -2.375);
    fails("=DOLLARDE(1.02,0)", ErrorKind::Div0);
    near("=DOLLARFR(1.125,16)", 1.02);
    near("=DOLLARFR(1.125,32)", 1.04);
    near("=DOLLARFR(DOLLARDE(7.13,16),16)", 7.13);
    fails("=DOLLARFR(1.125,-1)", ErrorKind::Num);
}
