use std::time::Instant;
fn main(){for f in std::env::args().skip(1){let d=std::fs::read_to_string(&f).unwrap();
let p=risc_c::netlist::parse_str(&d).unwrap(); let c=p.circuit.compile().unwrap(); let mut s=c.simulator(); s.options=p.solver_options.clone();
for a in &p.analyses { if let risc_c::netlist::Analysis::Transient{options,..}=a { let t=Instant::now(); let r=s.transient(options); println!("{f}: {} {:?} {:?}", r.as_ref().map(|v|v.len().to_string()).unwrap_or_else(|e|format!("{e:?}")), t.elapsed(), s.stats); } else {println!("{a:?}")} } }}
