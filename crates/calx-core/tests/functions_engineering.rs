//! Number bases, bit operations, the error function and unit conversion.
//! Reference values were worked out separately at 40 digits.

use calx_core::{evaluate, ErrorKind, Value};

fn eval(formula: &str) -> Value {
    evaluate(formula).unwrap_or_else(|e| panic!("{formula}: {e}"))
}

#[track_caller]
fn near(formula: &str, expected: f64) {
    match eval(formula) {
        Value::Number(x) => {
            let slack = 1e-13 * expected.abs();
            assert!(
                (x - expected).abs() <= slack,
                "{formula} gave {x}, expected {expected}"
            );
        }
        other => panic!("{formula} gave {other:?}, expected {expected}"),
    }
}

#[track_caller]
fn is_text(formula: &str, expected: &str) {
    assert_eq!(eval(formula), Value::text(expected), "{formula}");
}

#[track_caller]
fn fails(formula: &str, kind: ErrorKind) {
    assert_eq!(eval(formula), Value::Error(kind), "{formula}");
}

#[test]
fn to_decimal() {
    near("=BIN2DEC(1100100)", 100.0);
    near("=BIN2DEC(\"1111111111\")", -1.0);
    near("=BIN2DEC(\"1000000000\")", -512.0);
    fails("=BIN2DEC(102)", ErrorKind::Num);
    fails("=BIN2DEC(\"11111111111\")", ErrorKind::Num);
    near("=OCT2DEC(54)", 44.0);
    near("=OCT2DEC(\"7777777533\")", -165.0);
    fails("=OCT2DEC(8)", ErrorKind::Num);
    near("=HEX2DEC(\"a5\")", 165.0);
    near("=HEX2DEC(\"FFFFFFFF5B\")", -165.0);
    near("=HEX2DEC(\"7FFFFFFFFF\")", 549_755_813_887.0);
    fails("=HEX2DEC(\"G\")", ErrorKind::Num);
}

#[test]
fn from_decimal() {
    is_text("=DEC2BIN(9)", "1001");
    is_text("=DEC2BIN(9,6)", "001001");
    is_text("=DEC2BIN(-100)", "1110011100");
    is_text("=DEC2BIN(-512,4)", "1000000000");
    is_text("=DEC2BIN(0)", "0");
    fails("=DEC2BIN(512)", ErrorKind::Num);
    fails("=DEC2BIN(-513)", ErrorKind::Num);
    fails("=DEC2BIN(9,3)", ErrorKind::Num);
    fails("=DEC2BIN(9,-1)", ErrorKind::Num);
    is_text("=DEC2OCT(58,3)", "072");
    is_text("=DEC2OCT(-100)", "7777777634");
    fails("=DEC2OCT(536870912)", ErrorKind::Num);
    is_text("=DEC2HEX(100,4)", "0064");
    is_text("=DEC2HEX(-54)", "FFFFFFFFCA");
    is_text("=DEC2HEX(549755813887)", "7FFFFFFFFF");
    fails("=DEC2HEX(549755813888)", ErrorKind::Num);
    fails("=DEC2HEX(1E300)", ErrorKind::Num);
    fails("=DEC2HEX(\"abc\")", ErrorKind::Value);
}

#[test]
fn between_other_bases() {
    is_text("=BIN2HEX(11111011,4)", "00FB");
    is_text("=BIN2HEX(\"1111111111\")", "FFFFFFFFFF");
    fails("=BIN2HEX(1110,0)", ErrorKind::Num);
    is_text("=BIN2OCT(1100100)", "144");
    is_text("=BIN2OCT(\"1111111111\")", "7777777777");
    fails("=BIN2OCT(2)", ErrorKind::Num);
    is_text("=HEX2BIN(\"F\",8)", "00001111");
    is_text("=HEX2BIN(\"FFFFFFFFFF\")", "1111111111");
    fails("=HEX2BIN(\"200\")", ErrorKind::Num);
    is_text("=HEX2OCT(\"3B4E\")", "35516");
    is_text("=HEX2OCT(\"FFFFFFFF00\")", "7777777400");
    fails("=HEX2OCT(\"20000000\")", ErrorKind::Num);
    is_text("=OCT2BIN(3,3)", "011");
    is_text("=OCT2BIN(\"7777777000\")", "1000000000");
    fails("=OCT2BIN(1000)", ErrorKind::Num);
    is_text("=OCT2HEX(100,4)", "0040");
    is_text("=OCT2HEX(\"7777777533\")", "FFFFFFFF5B");
    fails("=OCT2HEX(9)", ErrorKind::Num);
    near("=HEX2DEC(DEC2HEX(-123456789))", -123_456_789.0);
}

#[test]
fn bit_operations() {
    near("=BITAND(13,25)", 9.0);
    near("=BITAND(5,2)", 0.0);
    fails("=BITAND(-1,2)", ErrorKind::Num);
    near("=BITOR(23,10)", 31.0);
    near("=BITOR(281474976710655,1)", 281_474_976_710_655.0);
    fails("=BITOR(281474976710656,1)", ErrorKind::Num);
    near("=BITXOR(5,3)", 6.0);
    near("=BITXOR(77,77)", 0.0);
    fails("=BITXOR(1.5,1)", ErrorKind::Num);
    near("=BITLSHIFT(4,2)", 16.0);
    near("=BITLSHIFT(16,-2)", 4.0);
    fails("=BITLSHIFT(1,48)", ErrorKind::Num);
    near("=BITRSHIFT(13,2)", 3.0);
    near("=BITRSHIFT(13,-2)", 52.0);
    fails("=BITRSHIFT(1,54)", ErrorKind::Num);
}

#[test]
fn comparisons() {
    near("=DELTA(5,4)", 0.0);
    near("=DELTA(5,5)", 1.0);
    near("=DELTA(0)", 1.0);
    fails("=DELTA(\"a\")", ErrorKind::Value);
    near("=GESTEP(5,4)", 1.0);
    near("=GESTEP(-1)", 0.0);
    near("=GESTEP(4,4)", 1.0);
    fails("=GESTEP(1,\"a\")", ErrorKind::Value);
}

#[test]
fn error_function() {
    near("=ERF(0)", 0.0);
    near("=ERF(1)", 0.8427007929497149);
    near("=ERF(1E-9)", 1.1283791670955127e-09);
    near("=ERF(-2.5)", -0.999593047982555);
    near("=ERF(1,2)", 0.15262147206923787);
    near("=ERF(5,6)", 1.5374382746913223e-12);
    near("=ERF(-6,-5)", 1.5374382746913223e-12);
    near("=ERF(-1,1)", 1.6854015858994298);
    fails("=ERF(\"a\")", ErrorKind::Value);
    near("=ERF.PRECISE(0.745)", 0.7079289200957377);
    near("=ERF.PRECISE(-1)+ERF.PRECISE(1)", 0.0);
    near("=ERF.PRECISE(10)", 1.0);
    near("=ERFC(0)", 1.0);
    near("=ERFC(0.5)", 0.4795001221869535);
    near("=ERFC(1.999)", 0.00469844334862949);
    near("=ERFC(1.499)", 0.03401396234814333);
    near("=ERFC(1.5)", 0.033894853524689274);
    near("=ERFC(2)", 0.004677734981047266);
    near("=ERFC(-3)", 1.9999779095030015);
    near("=ERFC.PRECISE(1)", 0.15729920705028513);
    near("=ERFC.PRECISE(10)", 2.088487583762545e-45);
    near("=ERFC.PRECISE(30)", 0.0);
}

#[test]
fn conversions_that_are_exact_by_definition() {
    near("=CONVERT(1,\"lbm\",\"kg\")", 0.45359237);
    near("=CONVERT(16,\"ozm\",\"lbm\")", 1.0);
    near("=CONVERT(1,\"stone\",\"lbm\")", 14.0);
    near("=CONVERT(1,\"mi\",\"km\")", 1.609344);
    near("=CONVERT(1,\"in\",\"cm\")", 2.54);
    near("=CONVERT(3,\"yd\",\"ft\")", 9.0);
    near("=CONVERT(1,\"Nmi\",\"m\")", 1852.0);
    near("=CONVERT(1,\"day\",\"hr\")", 24.0);
    near("=CONVERT(1,\"yr\",\"day\")", 365.25);
    near("=CONVERT(1500,\"ms\",\"sec\")", 1.5);
    near("=CONVERT(1,\"atm\",\"kPa\")", 101.325);
    near("=CONVERT(1,\"atm\",\"Torr\")", 760.0);
    near("=CONVERT(1,\"N\",\"dyn\")", 100_000.0);
    near("=CONVERT(1,\"lbf\",\"N\")", 4.4482216152605);
    near("=CONVERT(1,\"kWh\",\"MJ\")", 3.6);
    near("=CONVERT(1,\"cal\",\"J\")", 4.1868);
    near("=CONVERT(1,\"PS\",\"W\")", 735.49875);
    near("=CONVERT(1,\"HPh\",\"Wh\")", 745.6998715822702);
    near("=CONVERT(1,\"T\",\"ga\")", 10_000.0);
    near("=CONVERT(1,\"gal\",\"l\")", 3.785411784);
    near("=CONVERT(1,\"gal\",\"cup\")", 16.0);
    near("=CONVERT(1,\"uk_gal\",\"uk_pt\")", 8.0);
    near("=CONVERT(1,\"m3\",\"l\")", 1000.0);
    near("=CONVERT(1,\"ml\",\"cm^3\")", 1.0);
    near("=CONVERT(1,\"ft2\",\"in2\")", 144.0);
    near("=CONVERT(1,\"km2\",\"ha\")", 100.0);
    near("=CONVERT(1,\"mi2\",\"uk_acre\")", 640.0);
    near("=CONVERT(36,\"km/h\",\"m/s\")", 10.0);
    near("=CONVERT(1,\"kn\",\"km/hr\")", 1.852);
    near("=CONVERT(1,\"mph\",\"m/s\")", 0.44704);
    near("=CONVERT(1,\"byte\",\"bit\")", 8.0);
    near("=CONVERT(1,\"kibyte\",\"byte\")", 1024.0);
    near("=CONVERT(1,\"Mibyte\",\"kbyte\")", 1048.576);
}

#[test]
fn temperatures_have_offsets() {
    near("=CONVERT(68,\"F\",\"C\")", 20.0);
    near("=CONVERT(-40,\"C\",\"F\")", -40.0);
    near("=CONVERT(0,\"C\",\"K\")", 273.15);
    near("=CONVERT(0,\"K\",\"Rank\")+1", 1.0);
    near("=CONVERT(100,\"cel\",\"Reau\")", 80.0);
    near("=CONVERT(1,\"kK\",\"K\")", 1000.0);
}

#[test]
fn conversions_that_make_no_sense() {
    fails("=CONVERT(1,\"m\",\"kg\")", ErrorKind::NA);
    fails("=CONVERT(1,\"nope\",\"m\")", ErrorKind::NA);
    // Symbols are case-sensitive, and only some units take prefixes.
    fails("=CONVERT(1,\"FT\",\"m\")", ErrorKind::NA);
    fails("=CONVERT(1,\"kft\",\"m\")", ErrorKind::NA);
    fails("=CONVERT(1,\"kim\",\"m\")", ErrorKind::NA);
    fails("=CONVERT(1,\"kg2\",\"m2\")", ErrorKind::NA);
    fails("=CONVERT(\"x\",\"m\",\"ft\")", ErrorKind::Value);
}
