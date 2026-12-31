//! Package pinouts of the named devices in the built-in catalog, written down from their makers'
//! datasheets and kept apart from the generator that writes the manifests (`PD5`, `PINV3`).
//!
//! Each row is (package, pins, part ids). Pins are `number:function`. A device with several
//! units lists the pins of the unit its symbol shows, plus the supply pins when they are drawn.

pub const PINOUTS: &[(&str, &str, &str)] = &[
    // Diodes. The band marks lead 1, the cathode. A bidirectional TVS diode has no polarity.
    (
        "Axial and radial two-lead diodes",
        "1:k 2:a",
        "1n4001g 1n4004g 1n4007g 1n5400 1n5401 1n5402 1n5404 1n5406 1n5408 6a10 p600j fr104 \
         fr107 her108 mur120 mur460 uf4001 uf4004 uf4007 uf5408 1n4448 1n914 bav21 1n5711 \
         1n5817 1n5818 1n5819 1n5820 1n5821 1n5822 bat42 bat43 bat85 sb540 sb560 p6ke15a \
         bb139 bb910 bzx55c2v4 bzx55c2v7 bzx55c3v0 bzx55c3v3 bzx55c3v6 bzx55c3v9 \
         bzx55c4v3 bzx55c4v7 bzx55c5v1 bzx55c5v6 bzx55c6v2 bzx55c6v8 bzx55c7v5 bzx55c8v2 \
         bzx55c9v1 bzx55c10v bzx55c11v bzx55c12v bzx55c13v bzx55c15v bzx55c16v bzx55c18v \
         bzx55c20v bzx55c22v bzx55c24v bzx55c27v bzx55c30v bzx55c33v 1n4728a 1n4732a \
         1n4733a 1n4735a 1n4739a 1n4742a 1n4744a 1n4749a",
    ),
    (
        "SMA, SMB, SMC and SOD-123 diodes",
        "1:k 2:a",
        "s1m s3m ss14 ss24 ss34 mbr140 smbj5.0a smbj5.0ca smbj6.8a smbj12a smbj12ca smbj15a \
         smbj18a smbj24a smbj24ca smbj33a",
    ),
    (
        "Photodiodes and light-emitting diodes",
        "1:k 2:a",
        "bpw34 bpw41n led-0603-blue led-0603-green led-0603-red led-0603-white \
         led-0603-yellow led-0805-blue led-0805-green led-0805-red led-amber-5mm \
         led-blue-5mm led-green-5mm led-hp-white-1w led-ir-850nm led-ir-940nm \
         led-puregreen-5mm led-red-5mm led-uv-5mm led-warmwhite-5mm led-white-5mm led-yellow-5mm",
    ),
    // Two makers number the anode first.
    (
        "TO-92 varactor and 5 mm photodiode, anode first",
        "1:a 2:k",
        "mv209 sfh203",
    ),
    (
        "SOT-23 single diode, pin 2 not connected",
        "1:a 3:k",
        "bas16 bas116 bat54",
    ),
    ("SOT-23 series pair", "1:a 2:k 3:common", "bav99 bav199"),
    // Bipolar transistors
    (
        "TO-92 and TO-18, E B C",
        "1:e 2:b 3:c",
        "2n3904 2n2222a pn2222a 2n4401 s8050 ss9013 ss9014 2n5088 2n5551 mpsa42 2n2369 \
         2n3906 2n2907a pn2907a 2n4403 s8550 ss9015 2n5087 2n5401 mpsa92",
    ),
    (
        "TO-92 and TO-126, E C B",
        "1:e 2:c 3:b",
        "2sc1815 2sa1015 bd139 bd140",
    ),
    (
        "TO-92, C B E",
        "1:c 2:b 3:e",
        "bc337-25 bc337-40 bc547a bc548b bc548c bc327-25 bc327-40",
    ),
    (
        "TO-220, TO-247 and TO-264, B C E",
        "1:b 2:c 3:e",
        "tip31c tip41c mje3055t 2sc5200 tip32c tip42c mje2955t 2sa1943 tip120 tip122 tip125 tip127",
    ),
    (
        "SOT-23, B E C",
        "1:b 2:e 3:c",
        "mmbt3904 mmbt2222a mmbt3906",
    ),
    ("TO-92, B E C", "1:b 2:e 3:c", "mpsh10"),
    ("TO-3, base, emitter, case", "1:b 2:e 3:c", "2n3055 mj2955"),
    ("TO-92 Darlington, E B C", "1:e 2:b 3:c", "mpsa13"),
    ("TO-92 Darlington, C B E", "1:c 2:b 3:e", "bc517"),
    ("TO-18 phototransistor, E B C", "1:e 2:b 3:c", "bpw77nb"),
    // Field-effect transistors
    ("TO-92, S G D", "1:s 2:g 3:d", "2n7000 j174 j175 j176 j177"),
    ("TO-92, D G S", "1:d 2:g 3:s", "bs170 bs250 zvp2106a 2n3819"),
    (
        "SOT-23, G S D",
        "1:g 2:s 3:d",
        "2n7002 bss138 ao3400a dmg2302u irlml2502 si2302 bss84 ao3401a dmg2305ux irlml6402 \
         si2301 si2307",
    ),
    (
        "TO-220, G D S",
        "1:g 2:d 3:s",
        "irf640n irf740 irf840 stp10nk60z fqp30n06l irl540n irlb8721 irlz34n irlz44n stp55nf06l \
         irf1404 irf3205 irf3710 irf520n irf530n irf540n irfz44n fqp27p06 irf4905 irf9530n \
         irf9540n irf9z34n spp80p06p ndp6020p",
    ),
    (
        "TO-92, D S G",
        "1:d 2:s 3:g",
        "j201 j202 j309 j310 2n5457 2n5458 2n5459 mpf102 bf245a bf245b bf245c",
    ),
    // Thyristors
    ("TO-92, K G A", "1:k 2:g 3:a", "2n5060 2n5064 mcr100-6"),
    (
        "TO-220 and TO-126, K A G",
        "1:k 2:a 3:g",
        "tic106d c106d bt151-500r",
    ),
    (
        "TO-220, MT1 MT2 G",
        "1:mt1 2:mt2 3:g",
        "bt136-600 bt137-600 bt138-600 bt139-600 bta16-600b",
    ),
    ("TO-92, MT1 G MT2", "1:mt1 2:g 3:mt2", "mac97a6"),
    // Operational amplifiers
    (
        "8-pin dual, amplifier A",
        "1:out 2:in- 3:in+ 4:v- 8:v+",
        "lm358 lm258 lm2904 rc4558 njm4580 tl072 tl082 lf353 ne5532 opa2134 opa2132 mcp6002 \
         mcp602 lmv358 tlv2372",
    ),
    (
        "8-pin single",
        "2:in- 3:in+ 4:v- 6:out 7:v+",
        "lm741 ua741 tl071 tl081 lf356 lf411 ne5534 opa340 op07 ad8051 ad820",
    ),
    (
        "14-pin quad, amplifier A",
        "1:out 2:in- 3:in+ 4:v+ 11:v-",
        "lm324 tl074 tl084 mcp6004",
    ),
    (
        "SOT-23-5 single",
        "1:out 2:v- 3:in+ 4:in- 5:v+",
        "mcp6001 ad8605",
    ),
    // Comparators
    (
        "8-pin dual, comparator A",
        "1:out 2:in- 3:in+ 4:v- 8:v+",
        "lm393 lm2903 tlc3702",
    ),
    (
        "14-pin quad, the comparator on pins 2, 4 and 5",
        "2:out 3:v+ 4:in- 5:in+ 12:v-",
        "lm339 lm2901",
    ),
    (
        "8-pin single",
        "2:in- 3:in+ 4:v- 6:out 7:v+",
        "tlv3701 mcp6541",
    ),
    (
        "8-pin single with strobe",
        "1:emit 2:in+ 3:in- 4:v- 5:bal 6:strobe 7:out 8:v+",
        "lm311 lt1011",
    ),
    // Regulators and references
    (
        "TO-220 positive, IN GND OUT",
        "1:in 2:gnd 3:out",
        "lm7805 lm7806 lm7808 lm7809 lm7812 lm7815 lm7818 lm7824 lm2940-5.0",
    ),
    (
        "TO-92 positive, OUT GND IN",
        "1:out 2:gnd 3:in",
        "78l05 78l09 78l12 lp2950-3.3",
    ),
    (
        "TO-220 and TO-92 negative, GND IN OUT",
        "1:gnd 2:in 3:out",
        "lm7905 lm7912 lm7915 79l05",
    ),
    (
        "TO-92, GND IN OUT",
        "1:gnd 2:in 3:out",
        "mcp1700-33 mcp1700-50",
    ),
    ("TO-220 negative, ADJ IN OUT", "1:adj 2:in 3:out", "lm337"),
    (
        "TO-220 and SOT-223, ADJ OUT IN",
        "1:adj 2:out 3:in",
        "lm317 ams1117-adj",
    ),
    (
        "TO-220 and SOT-223, GND OUT IN",
        "1:gnd 2:out 3:in",
        "ams1117-1.8 ams1117-2.5 ams1117-3.3 ams1117-5.0 ld1117v33",
    ),
    (
        "SOT-23-5 with enable",
        "1:in 2:gnd 3:en 5:out",
        "ap2112k-3.3",
    ),
    ("TO-92, REF A K", "1:ref 2:a 3:k", "tl431"),
    // Switching regulators
    (
        "TO-220-5",
        "1:vin 2:out 3:gnd 4:fb 5:on/off",
        "lm2596-5.0 lm2596-3.3 lm2596-12 lm2596-adj lm2576-5.0 lm2576-adj",
    ),
    (
        "8-pin",
        "1:cb 2:nc 3:nc 4:fb 5:on/off 6:gnd 7:vin 8:vsw",
        "lm2675-5.0",
    ),
    (
        "8-pin",
        "1:sw_c 2:sw_e 3:ct 4:gnd 5:fb 6:vcc 7:ipk 8:drv_c",
        "mc34063",
    ),
    // Timers
    (
        "8-pin single",
        "1:gnd 2:trig 3:out 4:rst 5:ctrl 6:thr 7:dis 8:vcc",
        "ne555 lm555 sa555 se555 tlc555 lmc555 icm7555",
    ),
    (
        "14-pin dual, timer 1",
        "1:dis 2:thr 3:ctrl 4:rst 5:out 6:trig 7:gnd 14:vcc",
        "ne556",
    ),
    // Logic, unit 1 of each package
    (
        "14-pin quad 2-input gate, inputs 1 and 2",
        "1:a 2:b 3:y",
        "74hc00 74hc08 74hc32 74hc86 74hc266 74hct00 74hct08 74hct32 74hct86 74ls00 74ls08 \
         74ls32 74ls86 cd4001 cd4011 cd4070 cd4071 cd4077 cd4081 cd4093",
    ),
    (
        "14-pin quad 2-input gate, output 1",
        "1:y 2:a 3:b",
        "74hc02 74hct02 74ls02",
    ),
    (
        "14-pin hex gate",
        "1:a 2:y",
        "74hc04 74hc14 74hc34 74hct04 74hct14 74ls04 74ls14 cd4069 cd40106",
    ),
    (
        "SOT-23-5 single 2-input gate",
        "1:a 2:b 4:y",
        "sn74lvc1g00 sn74lvc1g08 sn74lvc1g32 sn74lvc1g86",
    ),
    (
        "SOT-23-5 single 1-input gate",
        "2:a 4:y",
        "sn74lvc1g04 sn74lvc1g17",
    ),
    (
        "14-pin dual D flip-flop",
        "1:rst 2:d 3:clk 4:set 5:q 6:qn",
        "74hc74 74hct74 74ls74",
    ),
    (
        "14-pin dual D flip-flop, CD4000",
        "1:q 2:qn 3:clk 4:rst 5:d 6:set",
        "cd4013",
    ),
    (
        "14-pin quad 3-state buffer",
        "1:oe 2:a 3:y",
        "74hc125 74hc126",
    ),
    (
        "SOT-23-5 single 3-state buffer",
        "1:oe 2:a 4:y",
        "sn74lvc1g125",
    ),
    // Optocouplers
    (
        "4-pin",
        "1:anode 2:cathode 3:emitter 4:collector",
        "pc817 pc817a pc817b pc817c pc817d el817 ltv-817 tlp521",
    ),
    (
        "6-pin, pin 3 not connected",
        "1:anode 2:cathode 4:emitter 5:collector 6:base",
        "4n25 4n26 4n35 4n36",
    ),
    // Sensors
    (
        "TO-92, VS OUT GND",
        "1:vcc 2:out 3:gnd",
        "lm35 tmp36 mcp9700",
    ),
    ("3-pin SIP, VCC GND OUT", "1:vcc 2:gnd 3:out", "ss49e a3144"),
    (
        "8-pin SOIC",
        "1:ip+ 2:ip+ 3:ip- 4:ip- 5:gnd 6:filter 7:viout 8:vcc",
        "acs712-05b acs712-20a",
    ),
    // Relays
    ("PCB relay", "1:com 2:coil+ 3:no 4:nc 5:coil-", "g5le-1-5v"),
    ("PCB relay", "1:coil+ 2:nc 3:no 4:com 5:coil-", "g2r-1-24v"),
    // Drivers
    (
        "16-pin",
        "1:en1,2 2:1a 3:1y 4:gnd 5:gnd 6:2y 7:2a 8:vcc2 9:en3,4 10:3a 11:3y 12:gnd 13:gnd 14:4y \
         15:4a 16:vcc1",
        "l293d",
    ),
    (
        "16-pin",
        "1:1b 2:2b 3:3b 4:4b 5:5b 6:6b 7:7b 8:e 9:com 10:7c 11:6c 12:5c 13:4c 14:3c 15:2c 16:1c",
        "uln2003a",
    ),
    (
        "TSSOP-16",
        "1:nsleep 2:aout1 3:aisen 4:aout2 5:bout2 6:bisen 7:bout1 8:nfault 9:bin1 10:bin2 11:vcp \
         12:vm 13:gnd 14:vint 15:ain2 16:ain1",
        "drv8833",
    ),
    (
        "8-pin",
        "1:oa 2:vcc 3:vcc 4:ob 5:gnd 6:ia 7:ib 8:gnd",
        "l9110s",
    ),
    (
        "8-pin, pins 1 and 8 not connected",
        "2:in_a 3:gnd 4:in_b 5:out_b 6:vdd 7:out_a",
        "tc4427",
    ),
    (
        "8-pin",
        "1:vdd 2:in 3:nc 4:gnd 5:gnd 6:out 7:out 8:vdd",
        "tc4420 mcp1407",
    ),
    (
        "8-pin",
        "1:vcc 2:in 3:sd 4:com 5:lo 6:vs 7:ho 8:vb",
        "ir2104",
    ),
];

/// The (number, function) pins of `id`, or `None` when the part is not a numbered device.
pub fn pinout(id: &str) -> Option<Vec<(&'static str, &'static str)>> {
    let (_, pins, _) = PINOUTS
        .iter()
        .find(|(_, _, ids)| ids.split_whitespace().any(|part| part == id))?;
    Some(
        pins.split_whitespace()
            .map(|pin| pin.split_once(':').expect("number:function"))
            .collect(),
    )
}
