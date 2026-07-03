#![no_std]
#![no_main]

use defmt::info;
use embassy_executor::Spawner;
use embassy_futures::join::join;
use embassy_nrf::gpio::{Input, Pull};
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::{bind_interrupts, peripherals, usb};
use embassy_time::{Duration, Timer};
use embassy_usb::class::hid::{Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, State};
use embassy_usb::{Builder, Config};
use {defmt_rtt as _, panic_probe as _};

bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => usb::vbus_detect::InterruptHandler;
});

static GAMEPAD_REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x05, // Usage (Game Pad)
    0xA1, 0x01, // Collection (Application)
    0x05, 0x09, //   Usage Page (Button)
    0x19, 0x01, //   Usage Minimum (Button 1)
    0x29, 0x0A, //   Usage Maximum (Button 10)
    0x15, 0x00, //   Logical Minimum (0)
    0x25, 0x01, //   Logical Maximum (1)
    0x75, 0x01, //   Report Size (1 bit)
    0x95, 0x0A, //   Report Count (10 buttons)
    0x81, 0x02, //   Input (Data, Var, Abs)
    0x75, 0x01, //   Report Size (1 bit) -- padding
    0x95, 0x06, //   Report Count (6 padding bits)
    0x81, 0x03, //   Input (Const, Var, Abs)
    0xC0, // End Collection
];

mod bit {
    pub const FRET_GREEN: u8 = 0;
    pub const FRET_RED: u8 = 1;
    pub const FRET_YELLOW: u8 = 2;
    pub const FRET_BLUE: u8 = 3;
    pub const FRET_ORANGE: u8 = 4;
    pub const STRUM_DOWN: u8 = 5;
    pub const STRUM_UP: u8 = 6;
    pub const WHAMMY: u8 = 7;
    pub const START: u8 = 8;
    pub const SELECT: u8 = 9;
}

const DEBOUNCE_CYCLES: u8 = 3;
const POLL_PERIOD: Duration = Duration::from_millis(2);

struct Debounced<'a> {
    input: Input<'a>,
    stable_pressed: bool,
    candidate_pressed: bool,
    count: u8,
}

impl<'a> Debounced<'a> {
    fn new(input: Input<'a>) -> Self {
        let pressed = input.is_low();
        Self {
            input,
            stable_pressed: pressed,
            candidate_pressed: pressed,
            count: DEBOUNCE_CYCLES,
        }
    }

    fn poll(&mut self) -> bool {
        let now_pressed = self.input.is_low();
        if now_pressed != self.candidate_pressed {
            self.candidate_pressed = now_pressed;
            self.count = 0;
        } else if self.count < DEBOUNCE_CYCLES {
            self.count += 1;
        }

        if self.count >= DEBOUNCE_CYCLES && self.stable_pressed != self.candidate_pressed {
            self.stable_pressed = self.candidate_pressed;
            return true;
        }
        false
    }
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let p = embassy_nrf::init(Default::default());
    info!("Polybar Guitar controller starting");

    // ---- USB setup ----
    let driver = usb::Driver::new(p.USBD, Irqs, HardwareVbusDetect::new(Irqs));

    let mut config = Config::new(0xc0de, 0xcafe);
    config.manufacturer = Some("DIY");
    config.product = Some("Polybar Guitar");
    config.serial_number = Some("POLYBAR-001");
    config.max_power = 100;
    config.max_packet_size_0 = 64;

    let mut config_descriptor = [0u8; 256];
    let mut bos_descriptor = [0u8; 256];
    let mut msos_descriptor = [0u8; 0];
    let mut control_buf = [0u8; 64];
    let mut hid_state = State::new();

    let mut builder = Builder::new(
        driver,
        config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );

    let hid_config = HidConfig {
        report_descriptor: GAMEPAD_REPORT_DESCRIPTOR,
        request_handler: None,
        poll_ms: 4,
        max_packet_size: 8,
        hid_subclass: HidSubclass::No,
        hid_boot_protocol: HidBootProtocol::None,
    };
    let mut writer = HidWriter::<_, 2>::new(&mut builder, &mut hid_state, hid_config);

    let mut usb = builder.build();
    let usb_fut = usb.run();

    // ---- Button inputs (pinouts from keyboard.toml) ----
    let mut fret_green = Debounced::new(Input::new(p.P0_09, Pull::Up));
    let mut fret_red = Debounced::new(Input::new(p.P0_10, Pull::Up));
    let mut fret_yellow = Debounced::new(Input::new(p.P1_11, Pull::Up));
    let mut fret_blue = Debounced::new(Input::new(p.P1_13, Pull::Up));
    let mut fret_orange = Debounced::new(Input::new(p.P1_15, Pull::Up));
    let mut strum_down = Debounced::new(Input::new(p.P0_02, Pull::Up));
    let mut strum_up = Debounced::new(Input::new(p.P0_29, Pull::Up));
    let mut whammy = Debounced::new(Input::new(p.P1_06, Pull::Up));
    let mut start = Debounced::new(Input::new(p.P1_04, Pull::Up));
    let mut select = Debounced::new(Input::new(p.P0_11, Pull::Up));

    let input_fut = async {
        let mut last_report: u16 = 0;
        loop {
            let changed = fret_green.poll()
                | fret_red.poll()
                | fret_yellow.poll()
                | fret_blue.poll()
                | fret_orange.poll()
                | strum_down.poll()
                | strum_up.poll()
                | whammy.poll()
                | start.poll()
                | select.poll();

            if changed {
                let mut report: u16 = 0;
                report |= (fret_green.stable_pressed as u16) << bit::FRET_GREEN;
                report |= (fret_red.stable_pressed as u16) << bit::FRET_RED;
                report |= (fret_yellow.stable_pressed as u16) << bit::FRET_YELLOW;
                report |= (fret_blue.stable_pressed as u16) << bit::FRET_BLUE;
                report |= (fret_orange.stable_pressed as u16) << bit::FRET_ORANGE;
                report |= (strum_down.stable_pressed as u16) << bit::STRUM_DOWN;
                report |= (strum_up.stable_pressed as u16) << bit::STRUM_UP;
                report |= (whammy.stable_pressed as u16) << bit::WHAMMY;
                report |= (start.stable_pressed as u16) << bit::START;
                report |= (select.stable_pressed as u16) << bit::SELECT;

                if report != last_report {
                    last_report = report;
                    let bytes = report.to_le_bytes();
                    if let Err(e) = writer.write(&bytes).await {
                        info!("HID write error: {:?}", defmt::Debug2Format(&e));
                    }
                }
            }

            Timer::after(POLL_PERIOD).await;
        }
    };

    join(usb_fut, input_fut).await;
}
