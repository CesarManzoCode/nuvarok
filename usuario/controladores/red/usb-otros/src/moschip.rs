//! MosChip MCS7830, 7832 y 7730: tramas sin cabecera al enviar y un byte de
//! estado al final de cada trama recibida.

use red_usb::preludio::*;

const LEER: u8 = 0x0e;
const ESCRIBIR: u8 = 0x0d;

const TABLA: u16 = 0x00;
const PHY_DATO: u16 = 0x0a;
const PHY_ORDEN: u16 = 0x0c;
const CONFIG: u16 = 0x0e;
const MAC: u16 = 0x0f;
const TRAMAS_TIRADAS: u16 = 0x15;
const UMBRAL_PAUSA: u16 = 0x16;

const PHY_LEER: u8 = 0x40;
const PHY_ESCRIBIR: u8 = 0x20;
const PHY_DIRECCION: u8 = 0x01;
const PHY_PENDIENTE: u8 = 0x80;
const PHY_LISTO: u8 = 0x40;

const C_ENVIAR: u8 = 0x08;
const C_TODOS_GRUPOS: u8 = 0x02;
const C_PROMISCUO: u8 = 0x01;
const TRAMA_CORRECTA: u8 = 0x20;

pub struct Moschip {
    puntos: Puntos,
    mac: [u8; 6],
    config: u8,
    /// La revisión C, con contador de tramas tiradas y umbral de pausa.
    revision_c: bool,
}

fn leer(usb: &Usb, reg: u16, b: &mut [u8]) -> Result<(), Fallo> {
    usb.leer_fab(LEER, 0, reg, b)
}

fn escribir(usb: &Usb, reg: u16, b: &[u8]) -> Result<(), Fallo> {
    usb.escribir_fab(ESCRIBIR, 0, reg, b)
}

struct Phy<'a>(&'a Usb);

impl Phy<'_> {
    fn operar(&self, orden: u8, reg: u8) -> Result<(), Fallo> {
        escribir(self.0, PHY_ORDEN, &[orden | PHY_DIRECCION, PHY_PENDIENTE | (reg & 0x1f)])?;
        for _ in 0..10 {
            espera::pausa_ms(1);
            let mut b = [0u8; 2];
            leer(self.0, PHY_ORDEN, &mut b)?;
            if b[1] & PHY_LISTO != 0 {
                return Ok(());
            }
        }
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el PHY no terminó con su registro {}", reg)))
    }
}

impl mii::Mii for Phy<'_> {
    fn mii_leer(&mut self, reg: u8) -> Result<u16, Fallo> {
        self.operar(PHY_LEER, reg)?;
        let mut b = [0u8; 2];
        leer(self.0, PHY_DATO, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn mii_escribir(&mut self, reg: u8, valor: u16) -> Result<(), Fallo> {
        escribir(self.0, PHY_DATO, &valor.to_le_bytes())?;
        self.operar(PHY_ESCRIBIR, reg)
    }
}

impl Moschip {
    pub fn iniciar(usb: &Usb, diario: &mut Diario) -> Result<Moschip, Fallo> {
        let (_, puntos) = usb.puntos_de(|_| true)?;
        let mut mac = [0u8; 6];
        // La primera lectura puede fallar recién enchufado.
        let mut leida = leer(usb, MAC, &mut mac);
        for _ in 0..4 {
            if leida.is_ok() {
                break;
            }
            leida = leer(usb, MAC, &mut mac);
        }
        leida?;
        let mut b = [0u8; 2];
        let revision_c = leer(usb, TRAMAS_TIRADAS, &mut b).is_ok();
        // El envío no funciona sin aceptar todos los grupos.
        let chip = Moschip { puntos, mac: mac_o_azar(Some(mac), diario), config: C_ENVIAR | C_TODOS_GRUPOS, revision_c };
        chip.programar(usb)?;
        mii::negociar(&mut Phy(usb), Negociar::Todo, false)?;
        Ok(chip)
    }

    fn programar(&self, usb: &Usb) -> Result<(), Fallo> {
        escribir(usb, MAC, &self.mac)?;
        escribir(usb, CONFIG, &[self.config])?;
        if self.revision_c {
            escribir(usb, UMBRAL_PAUSA, &[0])?;
        }
        Ok(())
    }
}

impl Chip for Moschip {
    fn nombre(&self) -> String {
        String::from(if self.revision_c { "MosChip MCS7830 (revisión C)" } else { "MosChip MCS7830" })
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { filtro: true, promiscuo: true, velocidades: velocidades::M10 | velocidades::M100, ..Capacidades::default() }
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: 1515, rx_en_vuelo: 24, tx: 0 }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        if !bufer.is_empty() {
            return Ok(false);
        }
        bufer.extend_from_slice(envio.datos);
        Ok(true)
    }

    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        match b.split_last() {
            Some((&TRAMA_CORRECTA, trama)) => recibo.simple(trama),
            _ => recibo.errores += 1,
        }
    }

    fn leer_enlace(&mut self, usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        mii::enlace(&mut Phy(usb), false)
    }

    fn contadores(&self, usb: &Usb, c: &mut Contadores) {
        let mut b = [0u8; 1];
        if self.revision_c && leer(usb, TRAMAS_TIRADAS, &mut b).is_ok() {
            c.otros.push((String::from("tramas tiradas por el chip (último contador)"), u64::from(b[0])));
        }
    }

    fn fijar_mac(&mut self, usb: &Usb, mac: [u8; 6]) -> Result<(), Fallo> {
        self.mac = mac;
        escribir(usb, MAC, &self.mac)
    }

    fn filtrar(&mut self, usb: &Usb, f: &Filtro) -> Result<(), Fallo> {
        let mut v = C_ENVIAR | C_TODOS_GRUPOS;
        if f.promiscuo || !f.direcciones.is_empty() {
            v |= C_PROMISCUO;
        }
        escribir(usb, TABLA, &crate::tabla(&f.grupos))?;
        self.config = v;
        escribir(usb, CONFIG, &[v])
    }

    fn negociar(&mut self, usb: &Usb, como: Negociar) -> Result<(), Fallo> {
        mii::negociar(&mut Phy(usb), como, false)
    }

    fn dormir(&mut self, usb: &Usb) -> Result<bool, Fallo> {
        self.detener(usb);
        Ok(false)
    }

    fn despertar(&mut self, usb: &mut Usb) -> Result<(), Fallo> {
        self.programar(usb)?;
        mii::negociar(&mut Phy(usb), Negociar::Todo, false)
    }

    fn detener(&mut self, usb: &Usb) {
        let _ = escribir(usb, CONFIG, &[0]);
    }
}
