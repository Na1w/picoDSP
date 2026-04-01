use alloc::sync::Arc;
use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH1, PIN_18, PIN_19, PIN_20, PIN_21, PIN_25, PIO0, USB};
use embassy_rp::pio::Pio;
use embassy_rp::usb::Driver;
use embassy_rp::Peri;

use crate::common::i2s::{self, I2S};
use crate::common::shared::{
    AUDIO_CHANNEL, BLOCK_SIZE, HEAP_SIZE, SAMPLE_RATE, USB_AUDIO_INTERNAL_CHANNEL,
};
use crate::control::midi::{midi_task, MidiControl};
use crate::data::storage::Storage;
use crate::usb::device;
use crate::usb::logger;

#[allow(clippy::too_many_arguments)]
pub async fn main_task(
    spawner: Spawner,
    usb: Peri<'static, USB>,
    pin_25: Peri<'static, PIN_25>,
    midi_control: Arc<MidiControl>,
    storage: Storage<'static>,
    pio0: Peri<'static, PIO0>,
    dma_ch1: Peri<'static, DMA_CH1>,
    pin_18: Peri<'static, PIN_18>,
    pin_19: Peri<'static, PIN_19>,
    pin_20: Peri<'static, PIN_20>,
    pin_21: Peri<'static, PIN_21>,
) {
    let usb_device = {
        let driver = Driver::new(usb, crate::Irqs);
        Some(device::init(spawner, driver))
    };

    let led = Output::new(pin_25, Level::Low);

    // Initialize MCLK on GP21 (GPOUT0)
    let _mclk = i2s::init_mclk(pin_21);

    // Initialize I2S
    let mut pio = Pio::new(pio0, crate::PioIrqs);
    let mut i2s = I2S::<PIO0, 0>::new(
        &mut pio.common,
        pio.sm0,
        dma_ch1.into(),
        pin_20, // DIN
        pin_18, // BCLK
        pin_19, // LRCK
    );

    if let Some(device) = usb_device {
        spawner
            .spawn(logger::logger_task(
                device.sender,
                SAMPLE_RATE,
                BLOCK_SIZE,
                HEAP_SIZE,
            ))
            .unwrap();
        spawner.spawn(logger::led_task(led)).unwrap();

        spawner
            .spawn(midi_task(
                device.midi_receiver,
                device.midi_sender,
                midi_control,
                storage,
            ))
            .unwrap();

        // Spawn a dedicated USB Audio task to prevent blocking I2S
        spawner
            .spawn(usb_microphone_task(device.microphone))
            .unwrap();

        let mut i2s_buffer = [0u32; BLOCK_SIZE / 2];

        loop {
            // Receive audio from Core 1
            let audio_data = AUDIO_CHANNEL.receive().await;

            // Prepare I2S buffer
            for (i, val) in i2s_buffer.iter_mut().enumerate() {
                let l_sample = audio_data.buffer[i * 2];
                let r_sample = audio_data.buffer[i * 2 + 1];

                let sample_l = (l_sample.clamp(-1.0, 1.0) * 32767.0) as i16;
                let sample_r = (r_sample.clamp(-1.0, 1.0) * 32767.0) as i16;

                // Pack into u32: Left in high 16 bits, Right in low 16 bits
                *val = ((sample_l as u32) << 16) | (sample_r as u16 as u32);
            }

            // Send to I2S (DMA)
            i2s.write(&i2s_buffer).await;

            // Send a copy to USB Audio task (Non-blocking: try_send)
            // If the internal USB queue is full, we drop the frame for USB but keep I2S running!
            let _ = USB_AUDIO_INTERNAL_CHANNEL.try_send(audio_data);
        }
    } else {
        loop {
            let _ = AUDIO_CHANNEL.receive().await;
        }
    }
}

#[embassy_executor::task]
pub async fn usb_microphone_task(
    mut microphone: crate::usb::uac1::Microphone<
        'static,
        embassy_rp::usb::Driver<'static, embassy_rp::peripherals::USB>,
    >,
) {
    let mut dsp_buffer: [f32; BLOCK_SIZE] = [0.0; BLOCK_SIZE];
    let mut dsp_buffer_idx = BLOCK_SIZE;

    loop {
        // We collect 48 frames (1ms @ 48kHz) as required by UAC1 protocol
        let mut usb_frames_collected = 0;
        let mut usb_audio_bytes = [0u8; 48 * 2 * 2];

        while usb_frames_collected < 48 {
            if dsp_buffer_idx >= BLOCK_SIZE {
                // Receive from internal channel (blocking this task only)
                let audio_data = USB_AUDIO_INTERNAL_CHANNEL.receive().await;
                dsp_buffer = audio_data.buffer;
                dsp_buffer_idx = 0;
            }

            if dsp_buffer_idx < BLOCK_SIZE {
                let available_floats = BLOCK_SIZE - dsp_buffer_idx;
                let available_frames = available_floats / 2;
                let needed_frames = 48 - usb_frames_collected;
                let frames_to_copy = available_frames.min(needed_frames);

                for _ in 0..frames_to_copy {
                    let l_sample = dsp_buffer[dsp_buffer_idx];
                    let r_sample = dsp_buffer[dsp_buffer_idx + 1];
                    dsp_buffer_idx += 2;

                    let sample_l = (l_sample.clamp(-1.0, 1.0) * 32767.0) as i16;
                    let sample_r = (r_sample.clamp(-1.0, 1.0) * 32767.0) as i16;

                    let bytes_l = sample_l.to_le_bytes();
                    let bytes_r = sample_r.to_le_bytes();

                    let byte_idx = usb_frames_collected * 4;
                    usb_audio_bytes[byte_idx] = bytes_l[0];
                    usb_audio_bytes[byte_idx + 1] = bytes_l[1];
                    usb_audio_bytes[byte_idx + 2] = bytes_r[0];
                    usb_audio_bytes[byte_idx + 3] = bytes_r[1];

                    usb_frames_collected += 1;
                }
            }
        }

        // Send to USB. If the computer is disconnected or slow, this will block
        // THIS task, but NOT the I2S loop on the main task.
        let _ = microphone.write_packet(&usb_audio_bytes).await;
    }
}
