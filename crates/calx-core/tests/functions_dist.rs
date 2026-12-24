//! Probability distributions, checked against closed forms, identities and
//! reference values worked out separately at 40 digits.

use calx_core::{evaluate, ErrorKind, Value};

fn eval(formula: &str) -> Value {
    evaluate(formula).unwrap_or_else(|e| panic!("{formula}: {e}"))
}

/// Agreement to a relative 1e-11.
#[track_caller]
fn near(formula: &str, expected: f64) {
    match eval(formula) {
        Value::Number(x) => {
            let slack = 1e-11 * expected.abs();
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

/// Two names for the same thing.
#[track_caller]
fn same(a: &str, b: &str) {
    assert!(
        matches!(eval(a), Value::Number(_)),
        "{a} gave {:?}",
        eval(a)
    );
    assert_eq!(eval(a), eval(b), "{a} and {b}");
}

#[test]
fn normal() {
    near("=NORM.DIST(42,40,1.5,TRUE)", 0.9087887802741321);
    near("=NORM.DIST(42,40,1.5,FALSE)", 0.10934004978399575);
    fails("=NORM.DIST(42,40,0,TRUE)", ErrorKind::Num);
    same("=NORMDIST(42,40,1.5,TRUE)", "=NORM.DIST(42,40,1.5,TRUE)");
    fails("=NORMDIST(1,0,-1,TRUE)", ErrorKind::Num);
    near("=NORM.S.DIST(0,TRUE)", 0.5);
    near("=NORM.S.DIST(-10,TRUE)", 7.619853024160525e-24);
    near("=NORM.S.DIST(-37,TRUE)", 5.725571222524577e-300);
    near("=NORM.S.DIST(1.7,TRUE)+NORM.S.DIST(-1.7,TRUE)", 1.0);
    near("=NORM.S.DIST(0,FALSE)", 0.3989422804014327);
    same("=NORMSDIST(1.96)", "=NORM.S.DIST(1.96,TRUE)");
    near("=NORMSDIST(1.96)", 0.9750021048517795);
    fails("=NORMSDIST(\"a\")", ErrorKind::Value);
    near("=PHI(0.75)", 0.30113743215480443);
    same("=PHI(-0.75)", "=PHI(0.75)");
    near("=GAUSS(2)", 0.4772498680518208);
    near("=GAUSS(-1E-6)", -3.989422804013662e-07);
    fails("=GAUSS(\"a\")", ErrorKind::Value);
}

#[test]
fn normal_inverse() {
    near("=NORM.S.INV(0.975)", 1.9599639845400543);
    near("=NORM.S.INV(0.01)", -2.326347874040841);
    near("=NORM.S.INV(1E-300)", -37.0470962993612);
    near("=NORM.S.INV(0.5)", 0.0);
    fails("=NORM.S.INV(0)", ErrorKind::Num);
    fails("=NORM.S.INV(1)", ErrorKind::Num);
    same("=NORMSINV(0.2)", "=NORM.S.INV(0.2)");
    near("=NORMSDIST(NORMSINV(0.123))", 0.123);
    fails("=NORMSINV(-0.1)", ErrorKind::Num);
    near("=NORM.INV(NORM.DIST(42,40,1.5,TRUE),40,1.5)", 42.0);
    near("=NORM.INV(0.5,7,3)", 7.0);
    fails("=NORM.INV(0.5,7,0)", ErrorKind::Num);
    same("=NORMINV(0.9,40,1.5)", "=NORM.INV(0.9,40,1.5)");
    fails("=NORMINV(2,40,1.5)", ErrorKind::Num);
}

#[test]
fn lognormal() {
    near("=LOGNORM.DIST(4,3.5,1.2,TRUE)", 0.03908355570680047);
    near("=LOGNORM.DIST(4,3.5,1.2,FALSE)", 0.017617596681819225);
    near("=LOGNORM.DIST(EXP(2),2,5,TRUE)", 0.5);
    fails("=LOGNORM.DIST(0,1,1,TRUE)", ErrorKind::Num);
    same("=LOGNORMDIST(4,3.5,1.2)", "=LOGNORM.DIST(4,3.5,1.2,TRUE)");
    fails("=LOGNORMDIST(4,3.5,0)", ErrorKind::Num);
    near("=LOGNORM.INV(LOGNORM.DIST(4,3.5,1.2,TRUE),3.5,1.2)", 4.0);
    near("=LOGNORM.INV(0.5,0,1)", 1.0);
    fails("=LOGNORM.INV(1,0,1)", ErrorKind::Num);
    same("=LOGINV(0.3,1,2)", "=LOGNORM.INV(0.3,1,2)");
}

#[test]
fn exponential_and_weibull() {
    near("=EXPON.DIST(0.2,10,TRUE)", 0.8646647167633873);
    near("=EXPON.DIST(0.2,10,FALSE)", 1.353352832366127);
    near("=EXPON.DIST(1E-12,1,TRUE)", 9.999999999995e-13);
    fails("=EXPON.DIST(-1,10,TRUE)", ErrorKind::Num);
    same("=EXPONDIST(0.2,10,TRUE)", "=EXPON.DIST(0.2,10,TRUE)");
    fails("=EXPONDIST(1,0,TRUE)", ErrorKind::Num);
    near("=WEIBULL.DIST(105,20,100,TRUE)", 0.9295813900692768);
    near("=WEIBULL.DIST(105,20,100,FALSE)", 0.03558886402450438);
    // With a shape of one it is the exponential distribution.
    near("=WEIBULL.DIST(3,1,2,TRUE)", 0.7768698398515702);
    near("=WEIBULL.DIST(0,1,2,FALSE)", 0.5);
    fails("=WEIBULL.DIST(1,0,2,TRUE)", ErrorKind::Num);
    same(
        "=WEIBULL(105,20,100,TRUE)",
        "=WEIBULL.DIST(105,20,100,TRUE)",
    );
    fails("=WEIBULL(-1,1,2,TRUE)", ErrorKind::Num);
}

#[test]
fn poisson() {
    near("=POISSON.DIST(2,5,FALSE)", 0.08422433748856833);
    near("=POISSON.DIST(2,5,TRUE)", 0.12465201948308115);
    near("=POISSON.DIST(0,5,TRUE)", 0.006737946999085467);
    near("=POISSON.DIST(1000,1000,FALSE)", 0.012614611348721499);
    near("=POISSON.DIST(1000000,1000000,TRUE)", 0.5002659614862837);
    near("=POISSON.DIST(0,0,FALSE)", 1.0);
    fails("=POISSON.DIST(-1,5,TRUE)", ErrorKind::Num);
    // Too large to sum up: an error rather than a wrong answer.
    fails("=POISSON.DIST(1E13,1E13,TRUE)", ErrorKind::Num);
    fails("=GAMMA.INV(0.3,1E14,1)", ErrorKind::Num);
    same("=POISSON(2,5,TRUE)", "=POISSON.DIST(2,5,TRUE)");
    fails("=POISSON(1,-1,TRUE)", ErrorKind::Num);
}

#[test]
fn binomial() {
    near("=BINOM.DIST(6,10,0.5,FALSE)", 210.0 / 1024.0);
    near("=BINOM.DIST(6,10,0.5,TRUE)", 848.0 / 1024.0);
    near("=BINOM.DIST(3,10,0.2,TRUE)", 0.8791261184);
    near("=BINOM.DIST(10,10,0.3,TRUE)", 1.0);
    near("=BINOM.DIST(500,1000,0.5,FALSE)", 0.0252250181783608);
    near("=BINOM.DIST(0,10,0,FALSE)", 1.0);
    near("=BINOM.DIST(9,10,1,TRUE)", 0.0);
    fails("=BINOM.DIST(11,10,0.5,TRUE)", ErrorKind::Num);
    fails("=BINOM.DIST(1,10,1.5,TRUE)", ErrorKind::Num);
    same("=BINOMDIST(6,10,0.5,TRUE)", "=BINOM.DIST(6,10,0.5,TRUE)");
    near("=BINOM.INV(6,0.5,0.75)", 4.0);
    near("=BINOM.INV(10,0.5,848/1024)", 6.0);
    near("=BINOM.INV(10,0.5,849/1024)", 7.0);
    near("=BINOM.INV(10,0.5,1)", 10.0);
    fails("=BINOM.INV(10,0.5,2)", ErrorKind::Num);
    same("=CRITBINOM(100,0.3,0.9)", "=BINOM.INV(100,0.3,0.9)");
    fails("=CRITBINOM(-1,0.3,0.9)", ErrorKind::Num);
}

#[test]
fn negative_binomial_and_hypergeometric() {
    near("=NEGBINOM.DIST(10,5,0.25,FALSE)", 0.05504866037517786);
    near("=NEGBINOM.DIST(10,5,0.25,TRUE)", 0.3135140584781766);
    near("=NEGBINOM.DIST(0,1,0.4,FALSE)", 0.4);
    fails("=NEGBINOM.DIST(1,0,0.4,FALSE)", ErrorKind::Num);
    near("=HYPGEOM.DIST(1,4,8,20,FALSE)", 0.3632610939112487);
    near("=HYPGEOM.DIST(1,4,8,20,TRUE)", 0.46542827657378744);
    near("=HYPGEOM.DIST(3,4,8,20,TRUE)", 0.9855521155830753);
    near("=HYPGEOM.DIST(4,4,8,20,TRUE)", 1.0);
    near(
        "=HYPGEOM.DIST(480,1000,5000,10000,TRUE)",
        0.09679011140011744,
    );
    // Twelve drawn from ten marked and five others: at least seven are marked.
    near("=HYPGEOM.DIST(7,12,10,15,TRUE)", 0.26373626373626374);
    fails("=HYPGEOM.DIST(6,12,10,15,TRUE)", ErrorKind::Num);
    fails("=HYPGEOM.DIST(5,4,8,20,TRUE)", ErrorKind::Num);
}

#[test]
fn gamma_function() {
    near("=GAMMA(5)", 24.0);
    near("=GAMMA(0.5)", 1.772453850905516);
    near("=GAMMA(-3.75)", 0.2678661288614166);
    near("=GAMMA(171.5)", 9.4833675668248e+307);
    fails("=GAMMA(0)", ErrorKind::Num);
    fails("=GAMMA(-2)", ErrorKind::Num);
    fails("=GAMMA(172)", ErrorKind::Num);
    near("=GAMMALN(4)", 1.791759469228055);
    near("=GAMMALN(0.001)", 6.907178885383853);
    near("=GAMMALN(1)", 0.0);
    near("=GAMMALN(1E6)", 12815504.569147611);
    fails("=GAMMALN(0)", ErrorKind::Num);
    same("=GAMMALN.PRECISE(4.5)", "=GAMMALN(4.5)");
    fails("=GAMMALN.PRECISE(-1)", ErrorKind::Num);
}

#[test]
fn gamma_distribution() {
    near("=GAMMA.DIST(10.00001131,9,2,TRUE)", 0.06809400386978733);
    near("=GAMMA.DIST(10.00001131,9,2,FALSE)", 0.032639130418294);
    near("=GAMMA.DIST(3,1,2,TRUE)", 0.7768698398515702);
    near("=GAMMA.DIST(0.3,0.05,1,TRUE)", 0.9543811218743458);
    near("=GAMMA.DIST(0,1,2,FALSE)", 0.5);
    fails("=GAMMA.DIST(-1,9,2,TRUE)", ErrorKind::Num);
    fails("=GAMMA.DIST(0,0.5,2,FALSE)", ErrorKind::Num);
    same("=GAMMADIST(10,9,2,TRUE)", "=GAMMA.DIST(10,9,2,TRUE)");
    fails("=GAMMADIST(1,0,2,TRUE)", ErrorKind::Num);
    near("=GAMMA.INV(GAMMA.DIST(10,9,2,TRUE),9,2)", 10.0);
    near("=GAMMA.INV(0.5,1,1)", std::f64::consts::LN_2);
    near("=GAMMA.DIST(GAMMA.INV(0.001,0.05,1),0.05,1,TRUE)", 0.001);
    near("=GAMMA.INV(0,9,2)", 0.0);
    fails("=GAMMA.INV(1,9,2)", ErrorKind::Num);
    fails("=GAMMA.INV(1.1,9,2)", ErrorKind::Num);
    same("=GAMMAINV(0.7,3,2)", "=GAMMA.INV(0.7,3,2)");
}

#[test]
fn beta_distribution() {
    near("=BETA.DIST(2,8,10,TRUE,1,3)", 0.6854705810546875);
    near("=BETA.DIST(2,8,10,FALSE,1,3)", 1.4837646484375);
    // Beta(1, b) and Beta(a, 1) have closed forms.
    near("=BETA.DIST(0.3,1,4,TRUE)", 0.7599);
    near("=BETA.DIST(0.3,4,1,TRUE)", 0.0081);
    near("=BETA.DIST(0,1,4,FALSE)", 4.0);
    near("=BETA.DIST(0.2,3,7,TRUE)+BETA.DIST(0.8,7,3,TRUE)", 1.0);
    fails("=BETA.DIST(4,8,10,TRUE,1,3)", ErrorKind::Num);
    fails("=BETA.DIST(0.5,0,1,TRUE)", ErrorKind::Num);
    same("=BETADIST(2,8,10,1,3)", "=BETA.DIST(2,8,10,TRUE,1,3)");
    fails("=BETADIST(2,8,10,3,3)", ErrorKind::Num);
    near("=BETA.INV(BETA.DIST(2,8,10,TRUE,1,3),8,10,1,3)", 2.0);
    near("=BETA.INV(0.0081,4,1)", 0.3);
    near("=BETA.INV(1,4,1,0,5)", 5.0);
    fails("=BETA.INV(0,4,1)", ErrorKind::Num);
    same("=BETAINV(0.6,2,3)", "=BETA.INV(0.6,2,3)");
}

#[test]
fn chi_squared() {
    near("=CHISQ.DIST(0.5,1,TRUE)", 0.5204998778130465);
    near("=CHISQ.DIST(2,3,FALSE)", 0.20755374871029736);
    near("=CHISQ.DIST(3,2,TRUE)", 0.7768698398515702);
    fails("=CHISQ.DIST(-1,2,TRUE)", ErrorKind::Num);
    near("=CHISQ.DIST.RT(18.307,10)", 0.050000589091398095);
    near("=CHISQ.DIST.RT(300,2)", 7.175095973164411e-66);
    fails("=CHISQ.DIST.RT(1,0)", ErrorKind::Num);
    same("=CHIDIST(18.307,10)", "=CHISQ.DIST.RT(18.307,10)");
    near("=CHISQ.INV(0.5,2)", 1.3862943611198906);
    near("=CHISQ.INV(0.93,1)", 3.2830202867595357);
    near("=CHISQ.INV(0,3)", 0.0);
    fails("=CHISQ.INV(1,3)", ErrorKind::Num);
    near("=CHISQ.INV.RT(0.05,10)", 18.307038053275146);
    near("=CHISQ.INV.RT(1E-100,2)", 460.51701859880916);
    fails("=CHISQ.INV.RT(-0.1,2)", ErrorKind::Num);
    same("=CHIINV(0.05,10)", "=CHISQ.INV.RT(0.05,10)");
}

#[test]
fn student_t() {
    // One degree of freedom is the Cauchy distribution.
    near("=T.DIST(1,1,TRUE)", 0.75);
    near("=T.DIST(-3,1,TRUE)", 0.10241638234956672);
    near("=T.DIST(1,3,FALSE)", 0.206748335783172);
    near("=T.DIST(0,7,TRUE)", 0.5);
    fails("=T.DIST(1,0,TRUE)", ErrorKind::Num);
    near("=T.DIST.RT(1.959999998,60)", 0.027322464987960437);
    near("=T.DIST.RT(-2,5)+T.DIST.RT(2,5)", 1.0);
    // Two degrees of freedom also have a closed form.
    near("=T.DIST.RT(50,2)", 0.00019988007994404028);
    fails("=T.DIST.RT(1,0.5)", ErrorKind::Num);
    near("=T.DIST.2T(1,1)", 0.5);
    near("=T.DIST.2T(1.96,1E9)", 0.04999579057372959);
    fails("=T.DIST.2T(-1,5)", ErrorKind::Num);
    same("=TDIST(1.96,60,2)", "=T.DIST.2T(1.96,60)");
    same("=TDIST(1.96,60,1)", "=T.DIST.RT(1.96,60)");
    fails("=TDIST(1.96,60,3)", ErrorKind::Num);
    near("=T.INV(0.75,2)", 0.816496580927726);
    near("=T.INV(0.75,1)", 1.0);
    near("=T.INV(0.1,1)", -3.0776835371752536);
    near("=T.INV(0.5,9)", 0.0);
    fails("=T.INV(0,9)", ErrorKind::Num);
    near("=T.INV.2T(0.05,10)", 2.228138851986275);
    near("=T.INV.2T(1E-50,1)", 6.366197723675813e+49);
    near("=T.INV.2T(1,10)", 0.0);
    fails("=T.INV.2T(0,10)", ErrorKind::Num);
    same("=TINV(0.05,60)", "=T.INV.2T(0.05,60)");
}

#[test]
fn f_distribution() {
    near("=F.DIST(15.2069,6,4,TRUE)", 0.9900000430027627);
    // With two degrees of freedom on top: 1 - (1 + 2x/d)^(-d/2).
    near("=F.DIST(3,2,8,TRUE)", 0.893377759266972);
    near("=F.DIST(3,2,8,FALSE)", 0.06092699470458737);
    near("=F.DIST(0,2,8,FALSE)", 1.0);
    fails("=F.DIST(-1,2,8,TRUE)", ErrorKind::Num);
    near("=F.DIST.RT(3,2,8)", 0.10662224073302791);
    near("=F.DIST.RT(4,1,12)-T.DIST.2T(2,12)+1", 1.0);
    fails("=F.DIST.RT(1,0,8)", ErrorKind::Num);
    same("=FDIST(15.2069,6,4)", "=F.DIST.RT(15.2069,6,4)");
    near("=F.INV(0.01,6,4)", 0.10930991412457854);
    near("=F.INV(0.5,7,7)", 1.0);
    near("=F.INV(0,6,4)", 0.0);
    fails("=F.INV(1,6,4)", ErrorKind::Num);
    near("=F.INV.RT(0.05,3,20)*F.INV(0.05,20,3)", 1.0);
    near("=F.INV.RT(F.DIST.RT(3,2,8),2,8)", 3.0);
    fails("=F.INV.RT(0,2,8)", ErrorKind::Num);
    same("=FINV(0.01,6,4)", "=F.INV.RT(0.01,6,4)");
}

#[test]
fn confidence_and_tests() {
    near("=CONFIDENCE.NORM(0.05,2.5,50)", 0.692951912174839);
    same("=CONFIDENCE(0.05,2.5,50)", "=CONFIDENCE.NORM(0.05,2.5,50)");
    near("=CONFIDENCE.NORM(0.1,1,4)*2", 1.6448536269514726);
    fails("=CONFIDENCE.NORM(0,2.5,50)", ErrorKind::Num);
    fails("=CONFIDENCE(0.05,0,50)", ErrorKind::Num);
    near("=CONFIDENCE.T(0.05,1,50)", 0.2841968554957299);
    near("=CONFIDENCE.T(0.5,3,2)", 2.1213203435596424);
    fails("=CONFIDENCE.T(0.05,1,1)", ErrorKind::Div0);
    near("=Z.TEST({3,6,7,8,6,5,4,2,1,9},5.1)", 0.5);
    near("=Z.TEST({3,6,7,8,6,5,4,2,1,9},4,2)", 0.04099516050019149);
    same("=ZTEST({1,2,3,4},2)", "=Z.TEST({1,2,3,4},2)");
    fails("=Z.TEST({2,2,2},1)", ErrorKind::Div0);
    fails("=Z.TEST({\"a\",\"b\"},1)", ErrorKind::NA);
    fails("=ZTEST({1,2},1,-1)", ErrorKind::Num);
    near("=PROB({0,1,2,3},{0.2,0.3,0.1,0.4},2)", 0.1);
    near("=PROB({0,1,2,3},{0.2,0.3,0.1,0.4},1,3)", 0.8);
    near("=PROB({0,1,2,3},{0.2,0.3,0.1,0.4},4,9)", 0.0);
    fails("=PROB({0,1},{0.2,0.3},1)", ErrorKind::Num);
    fails("=PROB({0,1,2},{0.5,0.5},1)", ErrorKind::NA);
}

#[test]
fn scalar_parameters_map_over_arrays() {
    near("=SUM(BINOM.DIST({0,1,2,3},3,0.35,FALSE))", 1.0);
    near("=SUM(NORM.S.INV({0.1,0.9}))+1", 1.0);
}

#[test]
fn inverses_undo_their_distributions() {
    for p in ["1E-9", "0.003", "0.2", "0.5", "0.77", "0.999"] {
        let x: f64 = p.parse().unwrap();
        for d in [1, 2, 5, 40, 3000] {
            near(&format!("=CHISQ.DIST(CHISQ.INV({p},{d}),{d},TRUE)"), x);
            near(&format!("=CHISQ.DIST.RT(CHISQ.INV.RT({p},{d}),{d})"), x);
            near(&format!("=T.DIST(T.INV({p},{d}),{d},TRUE)"), x);
            near(&format!("=T.DIST.2T(T.INV.2T({p},{d}),{d})"), x);
            near(&format!("=F.DIST(F.INV({p},{d},7),{d},7,TRUE)"), x);
            near(&format!("=F.DIST.RT(F.INV.RT({p},3,{d}),3,{d})"), x);
            near(
                &format!("=BETA.DIST(BETA.INV({p},{d}/3,1.5),{d}/3,1.5,TRUE)"),
                x,
            );
        }
    }
}
