use embassy_rp::clocks::{Gpout, GpoutSrc, GpoutPin};
use embassy_rp::dma::AnyChannel;
use embassy_rp::pio::{Common, Instance, StateMachine, PioPin};
use embassy_rp::pio_programs::i2s::{PioI2sOut, PioI2sOutProgram};
use embassy_rp::Peri;

pub struct I2S<'d, P: Instance, const SM: usize> {
    driver: PioI2sOut<'d, P, SM>,
}

impl<'d, P: Instance, const SM: usize> I2S<'d, P, SM> {
    pub fn new(
        pio: &mut Common<'d, P>,
        sm: StateMachine<'d, P, SM>,
        dma: Peri<'d, AnyChannel>,
        dout: Peri<'d, impl PioPin>,
        bclk: Peri<'d, impl PioPin>,
        lrck: Peri<'d, impl PioPin>,
    ) -> Self {
        let program = PioI2sOutProgram::new(pio);
        let driver = PioI2sOut::new(pio, sm, dma, dout, bclk, lrck, 48000, 16, &program);
        
        Self { driver }
    }

    pub async fn write(&mut self, data: &[u32]) {
        self.driver.write(data).await;
    }
}

pub fn init_mclk<'d, T: GpoutPin>(pin: Peri<'d, T>) -> Gpout<'d, T> {
    let mclk = Gpout::new(pin);
    mclk.set_src(GpoutSrc::Sys);
    mclk.set_div(12, 53); 
    mclk
}
