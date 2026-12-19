//! Consumer integration tests for `omnia-mcu` shared contracts (`MC1.0`, `MCD1`–`MCD4`, `MCK1`,
//! `MCK2`, `MCINV1`, `MCINV2`, `HF1`).

use std::sync::Arc;

use omnia_circuit::{Circuit, CircuitKey};
use omnia_doc::{Doc, PartId, SymbolId};
use omnia_mcu::{
    ATMEGA328P_CATALOG_KEY, ATMEGA328P_DIP28_PINS, ATMEGA328P_DIP28_PROFILE_ID, ATMEGA328P_RAMEND,
    AddressError, AvrPcWordAddr, AvrPort, CANCEL_CHECK_INTERVAL_CYCLES, DEFAULT_CLOCK_HZ,
    DEFAULT_MAX_CYCLES, DIP28_PIN_COUNT, DigitalDrive, DigitalDriver, DigitalLevel, DigitalNet,
    DigitalNetKey, DigitalTopology, DocSnapshotRef, FLASH_DIGEST_BYTES, FLASH_GAP_FILL,
    FLASH_SIZE_BYTES, FlashByteAddr, FlashDigest, FlashImage, FlashImageError, ImageError,
    MAX_CYCLES, MAX_HEX_INPUT_BYTES, MAX_IPC_REPLY_BYTES, MAX_IPC_REQUEST_BYTES, MAX_TRACE_CHANGES,
    McuEvent, McuFault, McuProfileRef, McuRunRequest, McuRunResult, NetPinEndpoint,
    PROTOCOL_VERSION, PhysicalPin, PinBinding, PinError, PortPin, PreviewPinMode, ProtocolError,
    RequestValidationError, RunId, RunMetadata, SUPPLY_VOLTAGE_MV, StaticPinRole, StopReason,
    TRACE_ROW_BYTES, TopologyError, TraceRow, TraceRowError, TraceSelection, WorkerReply,
    WorkerRequest, decode_reply, decode_request, dip28_pin_for_port, dip28_pin_spec, encode_reply,
    encode_request, load_intel_hex, resolve_net_level, validate_digital_topology,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

fn synthetic_request() -> McuRunRequest {
    let instance = PartId(1);
    let def_hash = [0xAB; FLASH_DIGEST_BYTES];
    let profile = McuProfileRef::atmega328p_dip28(SymbolId(0), def_hash);

    let pin_vcc = PhysicalPin::new(7).unwrap();
    let pin_gnd1 = PhysicalPin::new(8).unwrap();
    let pin_avcc = PhysicalPin::new(20).unwrap();
    let pin_gnd2 = PhysicalPin::new(22).unwrap();
    let pin_pb5 = PhysicalPin::new(19).unwrap();
    let pin_pd2 = PhysicalPin::new(4).unwrap();
    let pin_pb0 = PhysicalPin::new(14).unwrap();

    let net_vcc = DigitalNetKey(1);
    let net_gnd = DigitalNetKey(2);
    let net_loop = DigitalNetKey(3);
    let net_echo = DigitalNetKey(4);

    let nets = vec![
        DigitalNet {
            key: net_vcc,
            circuit_key: CircuitKey::Label(Arc::from("+5V")),
            name: "+5V".to_owned(),
            is_ground: false,
            is_vcc_5v: true,
            endpoints: vec![
                NetPinEndpoint {
                    instance,
                    pin: pin_vcc,
                    port_pin: None,
                    mode: PreviewPinMode::Power,
                },
                NetPinEndpoint {
                    instance,
                    pin: pin_avcc,
                    port_pin: None,
                    mode: PreviewPinMode::Power,
                },
            ],
        },
        DigitalNet {
            key: net_gnd,
            circuit_key: CircuitKey::Label(Arc::from("0")),
            name: "0".to_owned(),
            is_ground: true,
            is_vcc_5v: false,
            endpoints: vec![
                NetPinEndpoint {
                    instance,
                    pin: pin_gnd1,
                    port_pin: None,
                    mode: PreviewPinMode::Ground,
                },
                NetPinEndpoint {
                    instance,
                    pin: pin_gnd2,
                    port_pin: None,
                    mode: PreviewPinMode::Ground,
                },
            ],
        },
        DigitalNet {
            key: net_loop,
            circuit_key: CircuitKey::Label(Arc::from("PB5_PD2")),
            name: "PB5_PD2".to_owned(),
            is_ground: false,
            is_vcc_5v: false,
            endpoints: vec![
                NetPinEndpoint {
                    instance,
                    pin: pin_pb5,
                    port_pin: Some(PortPin::new(AvrPort::Pb, 5).unwrap()),
                    mode: PreviewPinMode::Gpio,
                },
                NetPinEndpoint {
                    instance,
                    pin: pin_pd2,
                    port_pin: Some(PortPin::new(AvrPort::Pd, 2).unwrap()),
                    mode: PreviewPinMode::Gpio,
                },
            ],
        },
        DigitalNet {
            key: net_echo,
            circuit_key: CircuitKey::Label(Arc::from("ECHO")),
            name: "ECHO".to_owned(),
            is_ground: false,
            is_vcc_5v: false,
            endpoints: vec![NetPinEndpoint {
                instance,
                pin: pin_pb0,
                port_pin: Some(PortPin::new(AvrPort::Pb, 0).unwrap()),
                mode: PreviewPinMode::Gpio,
            }],
        },
    ];

    let pins = vec![
        PinBinding {
            pin: pin_vcc,
            net: net_vcc,
            port_pin: None,
            mode: PreviewPinMode::Power,
        },
        PinBinding {
            pin: pin_avcc,
            net: net_vcc,
            port_pin: None,
            mode: PreviewPinMode::Power,
        },
        PinBinding {
            pin: pin_gnd1,
            net: net_gnd,
            port_pin: None,
            mode: PreviewPinMode::Ground,
        },
        PinBinding {
            pin: pin_gnd2,
            net: net_gnd,
            port_pin: None,
            mode: PreviewPinMode::Ground,
        },
        PinBinding {
            pin: pin_pb5,
            net: net_loop,
            port_pin: Some(PortPin::new(AvrPort::Pb, 5).unwrap()),
            mode: PreviewPinMode::Gpio,
        },
        PinBinding {
            pin: pin_pd2,
            net: net_loop,
            port_pin: Some(PortPin::new(AvrPort::Pd, 2).unwrap()),
            mode: PreviewPinMode::Gpio,
        },
        PinBinding {
            pin: pin_pb0,
            net: net_echo,
            port_pin: Some(PortPin::new(AvrPort::Pb, 0).unwrap()),
            mode: PreviewPinMode::Gpio,
        },
    ];

    let topology = DigitalTopology {
        instance,
        designator: "U1".to_owned(),
        profile,
        pins,
        nets,
    };

    // Synthetic little-endian instruction words (no execution performed in MC1.0).
    let image = FlashImage::from_padded_bytes(&[0x00, 0x00, 0x00, 0x00]).unwrap();
    let trace = TraceSelection::bounded(vec![net_loop, net_echo], vec![pin_pb5, pin_pd2, pin_pb0]);

    McuRunRequest::default_for(RunId(1), topology, image, trace)
}

#[test]
fn canonical_constants_match_mck1_mck2_and_hf1() {
    assert_eq!(MAX_HEX_INPUT_BYTES, 256 * 1024);
    assert_eq!(FLASH_SIZE_BYTES, 32 * 1024);
    assert_eq!(FLASH_GAP_FILL, 0xFF);
    assert_eq!(FLASH_DIGEST_BYTES, 32);

    assert_eq!(DEFAULT_CLOCK_HZ, 1_000_000);
    assert_eq!(DEFAULT_MAX_CYCLES, 100);
    assert_eq!(MAX_CYCLES, 10_000_000);
    assert_eq!(MAX_TRACE_CHANGES, 100_000);
    assert_eq!(MAX_IPC_REQUEST_BYTES, 64 * 1024);
    assert_eq!(MAX_IPC_REPLY_BYTES, 2 * 1024 * 1024);
    assert_eq!(TRACE_ROW_BYTES, 14);
    assert_eq!(CANCEL_CHECK_INTERVAL_CYCLES, 1_024);

    assert_eq!(ATMEGA328P_DIP28_PROFILE_ID, "atmega328p-dip28-1mhz-v1");
    assert_eq!(ATMEGA328P_CATALOG_KEY, "mcu-8-dip28");
    assert_eq!(DIP28_PIN_COUNT, 28);
    assert_eq!(ATMEGA328P_RAMEND, 0x08FF);
    assert_eq!(SUPPLY_VOLTAGE_MV, 5_000);
    assert_eq!(PROTOCOL_VERSION, 1);
}

#[test]
fn valid_synthetic_request_and_metadata_construct_cleanly() {
    let req = synthetic_request();
    assert_eq!(req.validate(), Ok(()));
    assert_eq!(req.clock_hz, DEFAULT_CLOCK_HZ);
    assert_eq!(req.max_cycles, DEFAULT_MAX_CYCLES);
    assert_eq!(req.image.as_bytes().len(), FLASH_SIZE_BYTES);
    assert_eq!(req.image.as_bytes()[0], 0x00);
    assert_eq!(req.image.as_bytes()[4], FLASH_GAP_FILL);
    assert_eq!(
        req.image.digest(),
        FlashDigest::of_bytes(req.image.as_bytes())
    );
    assert_eq!(req.image.digest().to_hex_lower().len(), 64);

    // Exercise result/metadata/event/fault contract types without fabricating a run.
    let doc = Doc::new();
    let fault = McuFault::UnsupportedIo {
        addr: 0x0044,
        pc: AvrPcWordAddr::new(0x0010).unwrap(),
        cycle: 12,
    };
    let meta = RunMetadata {
        run_id: req.run_id,
        snapshot: DocSnapshotRef {
            lineage: doc.lineage(),
            revision: doc.revision(),
        },
        profile: req.topology.profile.clone(),
        core_version: "avr-emulator=0.1.2-pending-mc2.2".to_owned(),
        clock_hz: req.clock_hz,
        initial_sp: ATMEGA328P_RAMEND,
        flash_digest: req.image.digest(),
        stop_reason: StopReason::Fault(fault.clone()),
    };
    let result = McuRunResult {
        metadata: meta,
        cycles_executed: 12,
        trace: Vec::new(),
    };
    assert_eq!(result.cycles_executed, 12);

    let event = McuEvent::Fault {
        run_id: req.run_id,
        fault,
    };
    assert!(matches!(event, McuEvent::Fault { .. }));

    let paused = McuEvent::Paused {
        run_id: req.run_id,
        cycle: 4,
    };
    let resumed = McuEvent::Resumed {
        run_id: req.run_id,
        cycle: 4,
    };
    assert!(matches!(paused, McuEvent::Paused { .. }));
    assert!(matches!(resumed, McuEvent::Resumed { .. }));

    let diag_reply = WorkerReply::InputDiagnostic {
        run_id: req.run_id,
        port: AvrPort::Pd,
        mask: 0x04,
        cycle: 5,
    };
    let paused_reply = WorkerReply::Paused {
        run_id: req.run_id,
        cycle: 6,
    };
    let resumed_reply = WorkerReply::Resumed {
        run_id: req.run_id,
        cycle: 6,
    };
    assert!(matches!(diag_reply, WorkerReply::InputDiagnostic { .. }));
    assert!(matches!(paused_reply, WorkerReply::Paused { .. }));
    assert!(matches!(resumed_reply, WorkerReply::Resumed { .. }));
}

#[test]
fn request_validation_rejects_out_of_bounds_parameters() {
    let mut req = synthetic_request();
    req.max_cycles = 0;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::InvalidCycleLimit {
            got: 0,
            max: MAX_CYCLES,
        })
    );

    let mut req = synthetic_request();
    req.max_cycles = MAX_CYCLES + 1;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::InvalidCycleLimit {
            got: MAX_CYCLES + 1,
            max: MAX_CYCLES,
        })
    );

    let mut req = synthetic_request();
    req.trace.max_changes = MAX_TRACE_CHANGES + 1;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::TraceLimitTooHigh {
            got: MAX_TRACE_CHANGES + 1,
            max: MAX_TRACE_CHANGES,
        })
    );

    let mut req = synthetic_request();
    req.cancel_check_interval_cycles = 0;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::InvalidCancelInterval {
            got: 0,
            max: CANCEL_CHECK_INTERVAL_CYCLES,
        })
    );

    let mut req = synthetic_request();
    req.cancel_check_interval_cycles = CANCEL_CHECK_INTERVAL_CYCLES + 1;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::InvalidCancelInterval {
            got: CANCEL_CHECK_INTERVAL_CYCLES + 1,
            max: CANCEL_CHECK_INTERVAL_CYCLES,
        })
    );

    let mut req = synthetic_request();
    req.clock_hz = 16_000_000;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::UnsupportedClockHz {
            got: 16_000_000,
            expected: DEFAULT_CLOCK_HZ,
        })
    );

    let mut req = synthetic_request();
    req.topology.profile.profile_id = "atmega2560".to_owned();
    assert!(matches!(
        req.validate(),
        Err(RequestValidationError::UnsupportedProfile { .. })
    ));

    let mut req = synthetic_request();
    let dup = req.topology.pins[0];
    req.topology.pins.push(dup);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::DuplicatePinBinding { pin: dup.pin })
    );

    let mut req = synthetic_request();
    req.topology.pins[0].net = DigitalNetKey(999);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::UnknownPinNet {
            pin: req.topology.pins[0].pin,
            net: DigitalNetKey(999),
        })
    );

    let mut req = synthetic_request();
    req.topology.pins[0].mode = PreviewPinMode::Gpio;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::PinSpecMismatch {
            pin: req.topology.pins[0].pin,
        })
    );

    let mut req = synthetic_request();
    req.topology.nets[0].is_ground = true;
    req.topology.nets[0].is_vcc_5v = true;
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::ConflictingNetRail {
            net: req.topology.nets[0].key,
        })
    );

    let mut req = synthetic_request();
    req.topology.nets = (1..=(DIP28_PIN_COUNT as u32 + 1))
        .map(|k| DigitalNet {
            key: DigitalNetKey(k),
            circuit_key: CircuitKey::Label(Arc::from(format!("N{k}"))),
            name: format!("N{k}"),
            is_ground: false,
            is_vcc_5v: false,
            endpoints: Vec::new(),
        })
        .collect();
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::TooManyNets {
            count: DIP28_PIN_COUNT as usize + 1,
            max: DIP28_PIN_COUNT as usize,
        })
    );

    let mut req = synthetic_request();
    let dup_net = req.topology.nets[0].clone();
    req.topology.nets.push(dup_net);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::DuplicateNetKey {
            net: req.topology.nets[0].key,
        })
    );

    let mut req = synthetic_request();
    req.topology.nets[0].endpoints[0].instance = PartId(99);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::ForeignEndpointInstance {
            net: req.topology.nets[0].key,
            instance: PartId(99),
            expected: req.topology.instance,
        })
    );

    let mut req = synthetic_request();
    req.topology.nets[2].endpoints[0].port_pin = Some(PortPin::new(AvrPort::Pb, 4).unwrap());
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::EndpointSpecMismatch {
            net: req.topology.nets[2].key,
            pin: req.topology.nets[2].endpoints[0].pin,
        })
    );

    let mut req = synthetic_request();
    let misplaced = NetPinEndpoint {
        instance: req.topology.instance,
        pin: PhysicalPin::new(14).unwrap(),
        port_pin: Some(PortPin::new(AvrPort::Pb, 0).unwrap()),
        mode: PreviewPinMode::Gpio,
    };
    req.topology.nets[2].endpoints.push(misplaced);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::EndpointBindingMismatch {
            net: req.topology.nets[2].key,
            pin: PhysicalPin::new(14).unwrap(),
        })
    );

    let mut req = synthetic_request();
    let dup_ep = req.topology.nets[0].endpoints[0];
    req.topology.nets[0].endpoints.push(dup_ep);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::DuplicateNetEndpoint {
            net: req.topology.nets[0].key,
            instance: dup_ep.instance,
            pin: dup_ep.pin,
        })
    );

    let mut req = synthetic_request();
    req.trace.net_keys.push(DigitalNetKey(777));
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::UnknownTraceNet {
            net: DigitalNetKey(777),
        })
    );

    let mut req = synthetic_request();
    let dup_trace_net = req.trace.net_keys[0];
    req.trace.net_keys.push(dup_trace_net);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::DuplicateTraceNet { net: dup_trace_net })
    );

    let mut req = synthetic_request();
    req.trace.pins = (1..=DIP28_PIN_COUNT)
        .map(|p| PhysicalPin::new(p).unwrap())
        .collect();
    req.trace.pins.push(PhysicalPin::new(1).unwrap());
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::TooManyTracePins {
            count: DIP28_PIN_COUNT as usize + 1,
            max: DIP28_PIN_COUNT as usize,
        })
    );

    let mut req = synthetic_request();
    let dup_trace_pin = req.trace.pins[0];
    req.trace.pins.push(dup_trace_pin);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::DuplicateTracePin { pin: dup_trace_pin })
    );

    let mut req = synthetic_request();
    let unbound_pin = PhysicalPin::new(23).unwrap();
    req.trace.pins.push(unbound_pin);
    assert_eq!(
        req.validate(),
        Err(RequestValidationError::UnknownTracePin { pin: unbound_pin })
    );
}

#[test]
fn mck1_address_and_flash_size_bounds() {
    let last_byte = FlashByteAddr::new((FLASH_SIZE_BYTES - 1) as u32).unwrap();
    assert_eq!(last_byte.raw(), 0x7FFF);
    assert_eq!(
        last_byte.to_pc_word(),
        Err(AddressError::UnalignedByteAddress { addr: 0x7FFF })
    );
    assert_eq!(
        last_byte.checked_add(1),
        Err(AddressError::ByteOutOfRange { addr: 0x8000 })
    );
    assert_eq!(
        FlashByteAddr::new(FLASH_SIZE_BYTES as u32),
        Err(AddressError::ByteOutOfRange { addr: 0x8000 })
    );

    let last_pc = AvrPcWordAddr::new(((FLASH_SIZE_BYTES / 2) - 1) as u16).unwrap();
    assert_eq!(last_pc.to_byte_addr().raw(), 0x7FFE);
    assert_eq!(last_pc.to_byte_addr().to_pc_word(), Ok(last_pc));
    assert_eq!(
        AvrPcWordAddr::new((FLASH_SIZE_BYTES / 2) as u16),
        Err(AddressError::WordOutOfRange { word: 0x4000 })
    );

    let oversized = vec![0u8; FLASH_SIZE_BYTES + 1];
    assert_eq!(
        FlashImage::from_padded_bytes(&oversized),
        Err(FlashImageError::ExceedsFlashSize {
            len: FLASH_SIZE_BYTES + 1,
            limit: FLASH_SIZE_BYTES,
        })
    );

    let blank = FlashImage::blank();
    assert!(blank.as_bytes().iter().all(|&b| b == FLASH_GAP_FILL));
    assert_eq!(blank.word_at(AvrPcWordAddr::new(0).unwrap()), 0xFFFF);
}

#[test]
fn mcd1_dip28_pin_table_is_complete_and_consistent() {
    assert_eq!(PhysicalPin::new(0), Err(PinError::InvalidPhysicalPin(0)));
    assert_eq!(PhysicalPin::new(29), Err(PinError::InvalidPhysicalPin(29)));
    assert_eq!(
        PortPin::new(AvrPort::Pb, 8),
        Err(PinError::InvalidPortBit(8))
    );

    assert_eq!(ATMEGA328P_DIP28_PINS.len(), 28);
    for (idx, row) in ATMEGA328P_DIP28_PINS.iter().enumerate() {
        let expected = (idx + 1) as u8;
        assert_eq!(row.physical.raw(), expected);
        assert_eq!(dip28_pin_spec(PhysicalPin::new(expected).unwrap()), row);
        if let Some(pp) = row.port_pin {
            assert_eq!(dip28_pin_for_port(pp), Some(row.physical));
        }
    }

    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(1).unwrap()).preview_mode,
        PreviewPinMode::ResetInput
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(4).unwrap()).port_pin,
        Some(PortPin::new(AvrPort::Pd, 2).unwrap())
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(7).unwrap()).static_role,
        StaticPinRole::Power
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(8).unwrap()).static_role,
        StaticPinRole::Ground
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(9).unwrap()).preview_mode,
        PreviewPinMode::ReservedClock
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(10).unwrap()).preview_mode,
        PreviewPinMode::ReservedClock
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(14).unwrap()).port_pin,
        Some(PortPin::new(AvrPort::Pb, 0).unwrap())
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(19).unwrap()).port_pin,
        Some(PortPin::new(AvrPort::Pb, 5).unwrap())
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(20).unwrap()).static_role,
        StaticPinRole::Power
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(21).unwrap()).static_role,
        StaticPinRole::PassiveRef
    );
    assert_eq!(
        dip28_pin_spec(PhysicalPin::new(22).unwrap()).static_role,
        StaticPinRole::Ground
    );
}

#[test]
fn mcd4_net_resolution_and_fault_display() {
    assert_eq!(resolve_net_level([]), DigitalLevel::HighZ);
    assert_eq!(
        resolve_net_level([DigitalDrive::HighZ, DigitalDrive::HighZ]),
        DigitalLevel::HighZ
    );
    assert_eq!(
        resolve_net_level([DigitalDrive::HighZ, DigitalDrive::WeakPullUp]),
        DigitalLevel::WeakHigh
    );
    assert_eq!(
        resolve_net_level([DigitalDrive::WeakPullUp, DigitalDrive::StrongLow]),
        DigitalLevel::Low
    );
    assert_eq!(
        resolve_net_level([DigitalDrive::WeakPullUp, DigitalDrive::StrongHigh]),
        DigitalLevel::High
    );
    assert_eq!(
        resolve_net_level([DigitalDrive::StrongLow, DigitalDrive::StrongHigh]),
        DigitalLevel::ConflictX
    );

    let contention = McuFault::Contention {
        net_key: DigitalNetKey(3),
        driver_a: DigitalDriver {
            instance: PartId(1),
            pin: PhysicalPin::new(19).unwrap(),
            drive: DigitalDrive::StrongHigh,
        },
        driver_b: DigitalDriver {
            instance: PartId(1),
            pin: PhysicalPin::new(4).unwrap(),
            drive: DigitalDrive::StrongLow,
        },
        cycle: 42,
    };
    let text = contention.to_string();
    assert!(text.contains("42"));
    assert!(text.contains("pin 19"));
    assert!(text.contains("pin 4"));

    let unresolved = McuFault::UnresolvedInput {
        port: AvrPort::Pd,
        mask: 0x04,
        cycle: 9,
    };
    assert!(unresolved.to_string().contains("PD"));
    assert!(unresolved.to_string().contains("0x04"));
}

#[test]
fn stubs_return_typed_errors_and_never_fake_success() {
    // MC2.1 image stub
    assert_eq!(
        load_intel_hex(":00000001FF\n"),
        Err(ImageError::NotImplemented)
    );
    let too_big_hex = "a".repeat(MAX_HEX_INPUT_BYTES + 1);
    assert_eq!(
        load_intel_hex(&too_big_hex),
        Err(ImageError::InputTooLarge {
            bytes: MAX_HEX_INPUT_BYTES + 1,
            limit: MAX_HEX_INPUT_BYTES,
        })
    );

    // MC1.2 topology stub
    let doc = Doc::new();
    let symbols = SymbolLibrary::builtin();
    let circuit = Circuit::build(&doc, &symbols);
    let bindings = circuit.bindings(&doc).unwrap();
    assert_eq!(
        validate_digital_topology(&doc, bindings, &[]),
        Err(TopologyError::NotImplemented)
    );
    let other_doc = Doc::new();
    assert!(matches!(
        validate_digital_topology(&other_doc, bindings, &[]),
        Err(TopologyError::StaleBindings(_))
    ));

    // MC2.0 protocol stubs
    let req = WorkerRequest::Cancel { run_id: RunId(7) };
    let mut out = Vec::new();
    assert!(matches!(
        encode_request(&req, &mut out),
        Err(ProtocolError::NotImplemented)
    ));
    assert!(matches!(
        decode_request(&[0u8; 4]),
        Err(ProtocolError::NotImplemented)
    ));
    assert!(matches!(
        decode_request(&vec![0u8; MAX_IPC_REQUEST_BYTES + 1]),
        Err(ProtocolError::RequestTooLarge { .. })
    ));

    let reply = WorkerReply::Cancelled {
        run_id: RunId(7),
        cycle: 10,
    };
    assert!(matches!(
        encode_reply(&reply, &mut out),
        Err(ProtocolError::NotImplemented)
    ));
    assert!(matches!(
        decode_reply(&[0u8; 4]),
        Err(ProtocolError::NotImplemented)
    ));
    assert!(matches!(
        decode_reply(&vec![0u8; MAX_IPC_REPLY_BYTES + 1]),
        Err(ProtocolError::ReplyTooLarge { .. })
    ));
}

#[test]
fn trace_row_rejects_invalid_pin_and_state() {
    let mut bytes = TraceRow {
        cycle: 100,
        net_key: DigitalNetKey(3),
        pin: PhysicalPin::new(19).unwrap(),
        state: DigitalLevel::High,
    }
    .to_le_bytes();
    assert_eq!(bytes.len(), TRACE_ROW_BYTES);

    bytes[12] = 0;
    assert_eq!(
        TraceRow::from_le_bytes(bytes),
        Err(TraceRowError::InvalidPhysicalPin(0))
    );

    bytes[12] = 19;
    bytes[13] = 99;
    assert_eq!(
        TraceRow::from_le_bytes(bytes),
        Err(TraceRowError::InvalidDigitalLevel(99))
    );
}

proptest! {
    #[test]
    fn trace_row_round_trips_14_bytes(
        cycle in any::<u64>(),
        net_key in any::<u32>(),
        pin in 1u8..=DIP28_PIN_COUNT,
        state in 0u8..=4u8,
    ) {
        let row = TraceRow {
            cycle,
            net_key: DigitalNetKey(net_key),
            pin: PhysicalPin::new(pin).unwrap(),
            state: DigitalLevel::from_u8(state).unwrap(),
        };
        let encoded = row.to_le_bytes();
        prop_assert_eq!(encoded.len(), TRACE_ROW_BYTES);
        prop_assert_eq!(TraceRow::from_le_bytes(encoded), Ok(row));
    }

    #[test]
    fn resolve_net_level_is_order_independent(
        mut drives in prop::collection::vec(0u8..=3u8, 0..16),
    ) {
        let to_drive = |b: u8| match b {
            0 => DigitalDrive::HighZ,
            1 => DigitalDrive::WeakPullUp,
            2 => DigitalDrive::StrongLow,
            _ => DigitalDrive::StrongHigh,
        };
        let forward = resolve_net_level(drives.iter().copied().map(to_drive));
        drives.reverse();
        let reversed = resolve_net_level(drives.iter().copied().map(to_drive));
        prop_assert_eq!(forward, reversed);
    }
}
