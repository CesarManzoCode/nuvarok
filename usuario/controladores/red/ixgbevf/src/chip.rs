//! Los registros de la función virtual (cotejados con los encabezados de datos
//! de Intel en DPDK, I-077).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::red::{Capacidades, Contadores, EstadoEnlace};
use controlador::modulo::Diario;
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use intel_ethernet::colas::BUFER;
use intel_ethernet::formatos::Avanzado;
use intel_ethernet::tarjeta::{Anillos, Chip, Config, MTU_MAXIMO, Nivel, Sucesos};
use intel_ethernet::{azar, mac_texto, mac_valida};

use crate::buzon::{BIEN, Buzon, REINICIO_EN_CURSO, REINICIO_HECHO};

const CTRL: usize = 0x0;
const STATUS: usize = 0x8;
const LINKS: usize = 0x10;
const EICR: usize = 0x100;
const EIMS: usize = 0x108;
const EIMC: usize = 0x10c;
const IVAR_MISC: usize = 0x140;
const PSRTYPE: usize = 0x300;
const MRQC: usize = 0x3000;
const CTRL_RST: u32 = 0x0400_0000;
const ENCENDIDA: u32 = 0x0200_0000;
const VACIAR: u32 = 0x0400_0000;
const VME: u32 = 0x4000_0000;

// Órdenes del buzón.
const REINICIAR: u32 = 0x01;
const PONER_MAC: u32 = 0x02;
const MULTIDIFUSION: u32 = 0x03;
const VLAN: u32 = 0x04;
const TRAMA_MAXIMA: u32 = 0x05;
const NEGOCIAR_API: u32 = 0x08;
const COLAS: u32 = 0x09;
const MODO_GRUPO: u32 = 0x0c;

fn rx(q: usize, d: usize) -> usize {
    0x1000 + q * 0x40 + d
}

fn tx(q: usize, d: usize) -> usize {
    0x2000 + q * 0x40 + d
}

pub struct Funcion {
    regs: Registros,
    id: u16,
    buzon: Buzon,
    /// Versión del buzón acordada, como número de la enumeración de la física.
    api: u32,
    colas_fisica: u16,
    /// Desplazamiento de la tabla de multidifusión que dio la física.
    tipo_mta: u32,
    vectores: u32,
    colas: u16,
    /// Las VLAN que se le pidieron a la física.
    vlans: Vec<u16>,
    colgada: bool,
}

impl Funcion {
    pub fn nueva(regs: Registros, id: u16) -> Funcion {
        Funcion {
            regs,
            id,
            buzon: Buzon::default(),
            api: 0,
            colas_fisica: 1,
            tipo_mta: 0,
            vectores: 1,
            colas: 1,
            vlans: Vec::new(),
            colgada: false,
        }
    }

    /// Las X550 y posteriores tienen su propia tabla de reparto.
    fn tiene_rss(&self) -> bool {
        matches!(self.id, 0x1565 | 0x1564 | 0x15a8 | 0x15a9 | 0x15c5 | 0x15b4)
    }

    fn apagar_colas(&self) {
        let r = &self.regs;
        r.escribir32(EIMC, 7);
        let _ = r.leer32(EICR);
        for q in 0..8 {
            r.escribir32(tx(q, 0x28), VACIAR);
            r.cambiar32(rx(q, 0x28), ENCENDIDA, 0);
        }
        r.asentar(STATUS);
        espera::pausa_ms(2);
    }

    /// Reinicia la función y saluda a la física. Devuelve la MAC que le asignó.
    fn reiniciar(&mut self, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        self.apagar_colas();
        self.api = 0;
        self.regs.escribir32(CTRL, CTRL_RST);
        self.regs.asentar(STATUS);
        espera::pausa_ms(50);
        let (r, buzon) = (&self.regs, &mut self.buzon);
        if !espera::hasta(2_000_000, || !buzon.visto(r, REINICIO_EN_CURSO | REINICIO_HECHO)) {
            return Err(Fallo::plazo("que la función física termine de reiniciar la virtual"));
        }
        for q in 0..8 {
            for base in [rx(q, 0x10), rx(q, 0x18), rx(q, 0x28), tx(q, 0x10), tx(q, 0x18), tx(q, 0x28), tx(q, 0x38), tx(q, 0x3c)] {
                self.regs.escribir32(base, 0);
            }
        }
        self.regs.escribir32(PSRTYPE, 0);
        let mut m = [REINICIAR, 0, 0, 0];
        let aceptada = self.buzon.pedir(&self.regs, &mut m).map_err(|f| f.en("¿está cargado el controlador de la función física?"))?;
        let mut mac = [0u8; 6];
        if aceptada && m[0] & BIEN != 0 {
            let a = m[1].to_le_bytes();
            let b = m[2].to_le_bytes();
            mac = [a[0], a[1], a[2], a[3], b[0], b[1]];
        }
        self.tipo_mta = m[3];
        // La versión más nueva que la física entienda.
        for version in [6u32, 5, 4, 3, 2] {
            let mut m = [NEGOCIAR_API, version, 0];
            if self.buzon.pedir(&self.regs, &mut m)? && m[0] & BIEN != 0 {
                self.api = version;
                break;
            }
        }
        self.colas_fisica = 1;
        if self.api >= 2 {
            let mut m = [COLAS, 0, 0, 0, 0];
            if self.buzon.pedir(&self.regs, &mut m)? {
                self.colas_fisica = m[2].clamp(1, 8).min(m[1].clamp(1, 8)) as u16;
            }
        }
        self.buzon.visto(&self.regs, REINICIO_EN_CURSO | REINICIO_HECHO);
        diario.anotar(format!("función virtual lista: buzón versión {}, {} colas", self.api, self.colas_fisica));
        Ok(mac)
    }

    pub fn identificar(&mut self, diario: &mut Diario) -> Result<[u8; 6], Fallo> {
        if self.regs.ausente(STATUS) {
            return Err(Fallo::ausente("STATUS se lee todo unos"));
        }
        self.reiniciar(diario)
    }

    fn pedir(&mut self, orden: &mut [u32], que: &str) -> Result<(), Fallo> {
        match self.buzon.pedir(&self.regs, orden) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Fallo::nuevo(Causa::Rechazado, format!("la función física rechazó {que} (respuesta {:#010x})", orden[0]))),
            Err(f) => Err(f.en(que)),
        }
    }

    fn programar_filtro(&mut self, c: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        let mut m = [PONER_MAC, 0, 0];
        let a = &c.mac;
        m[1] = u32::from_le_bytes([a[0], a[1], a[2], a[3]]);
        m[2] = u32::from(u16::from_le_bytes([a[4], a[5]]));
        let mac = self.pedir(&mut m, &format!("la dirección {}", mac_texto(a)));
        // Hasta 30 grupos, por su número en la tabla de 4096.
        let corrimiento = match self.tipo_mta & 3 {
            0 => (4, 4),
            1 => (3, 5),
            2 => (2, 6),
            _ => (0, 8),
        };
        let cuantos = c.filtro.grupos.len().min(30);
        let mut m = [0u32; 16];
        m[0] = MULTIDIFUSION | (cuantos as u32) << 16;
        for (i, g) in c.filtro.grupos.iter().take(cuantos).enumerate() {
            let v = (u32::from(g[4]) >> corrimiento.0 | u32::from(g[5]) << corrimiento.1) & 0xfff;
            m[1 + i / 2] |= v << (16 * (i % 2));
        }
        if let Err(f) = self.pedir(&mut m, "los grupos de multidifusión") {
            diario.avisar(f.texto);
        }
        if self.api >= 3 {
            let modo = if c.filtro.promiscuo && self.api >= 4 {
                3
            } else if c.filtro.todos_los_grupos || c.filtro.grupos.len() > 30 {
                2
            } else {
                1
            };
            if let Err(f) = self.pedir(&mut [MODO_GRUPO, modo], "el modo de recepción") {
                // Solo una función de confianza puede pedir todo.
                diario.avisar(f.texto);
            }
        }
        let nuevas: Vec<u16> = c.vlans.clone().unwrap_or_default();
        for id in self.vlans.clone() {
            if !nuevas.contains(&id) {
                let _ = self.pedir(&mut [VLAN, u32::from(id)], "quitar una VLAN");
            }
        }
        for &id in &nuevas {
            if let Err(f) = self.pedir(&mut [VLAN | 1 << 16, u32::from(id)], &format!("la VLAN {id}")) {
                diario.avisar(f.texto);
            }
        }
        self.vlans = nuevas;
        for q in 0..usize::from(self.colas) {
            self.regs.cambiar32(rx(q, 0x28), VME, if c.vlans.is_some() { VME } else { 0 });
        }
        mac
    }
}

impl Chip for Funcion {
    type Tx = Avanzado;
    type Rx = Avanzado;

    fn nombre(&self) -> String {
        format!("Intel Ethernet 10G, función virtual {:#06x}", self.id)
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            mtu_maximo: MTU_MAXIMO,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 65535,
            vlan: true,
            filtro: true,
            promiscuo: self.api >= 4,
            ..Capacidades::default()
        }
    }

    fn colas_maximas(&self) -> u16 {
        self.colas_fisica.min(2)
    }

    fn arrancar(&mut self, a: &Anillos, c: &Config, nivel: Nivel, diario: &mut Diario) -> Result<(), Fallo> {
        self.colas = a.colas();
        self.vectores = a.vectores;
        self.colgada = false;
        if nivel >= Nivel::Funcion {
            self.reiniciar(diario)?;
            self.vlans.clear();
        }
        let mut m = [TRAMA_MAXIMA, c.trama_maxima()];
        if let Err(f) = self.pedir(&mut m, "la trama máxima") {
            // Con el MTU normal no hace falta.
            if c.mtu > 1500 {
                return Err(f);
            }
            diario.anotar(f.texto);
        }
        let r = &self.regs;
        for (q, &bus) in a.tx.iter().enumerate() {
            r.escribir32(tx(q, 0x00), bus as u32);
            r.escribir32(tx(q, 0x04), (bus >> 32) as u32);
            r.escribir32(tx(q, 0x08), a.entradas() * 16);
            r.escribir32(tx(q, 0x10), 0);
            r.escribir32(tx(q, 0x18), 0);
            r.escribir32(tx(q, 0x28), ENCENDIDA | 32);
            if !espera::hasta(10_000, || r.leer32(tx(q, 0x28)) & ENCENDIDA != 0) {
                return Err(Fallo::plazo(&format!("habilitar la cola de envío {q}")));
            }
        }
        for (q, &bus) in a.rx.iter().enumerate() {
            r.escribir32(rx(q, 0x00), bus as u32);
            r.escribir32(rx(q, 0x04), (bus >> 32) as u32);
            r.escribir32(rx(q, 0x08), a.entradas() * 16);
            r.escribir32(rx(q, 0x10), 0);
            r.escribir32(rx(q, 0x18), 0);
            r.escribir32(rx(q, 0x14), (BUFER / 1024) as u32 | 0x0200_0000 | 0x1000_0000);
            r.escribir32(rx(q, 0x28), ENCENDIDA);
            if !espera::hasta(10_000, || r.leer32(rx(q, 0x28)) & ENCENDIDA != 0) {
                return Err(Fallo::plazo(&format!("habilitar la cola de recepción {q}")));
            }
        }
        // Cabeceras que se reconocen y cuántas colas se reparten.
        let reparto = if a.colas() > 1 { 1u32 << 29 } else { 0 };
        r.escribir32(PSRTYPE, 0x1330 | reparto);
        if a.colas() > 1 && self.tiene_rss() {
            let mut clave = [0u8; 40];
            azar(&mut clave);
            for (i, p) in clave.chunks_exact(4).enumerate() {
                r.escribir32(0x3100 + i * 4, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
            }
            for i in 0..16 {
                // Entradas alternadas entre las dos colas.
                r.escribir32(0x3200 + i * 4, 0x0100_0100);
            }
            r.escribir32(MRQC, 0x1 | 0x00f3_0000);
        }
        self.programar_filtro(c, diario)?;
        let r = &self.regs;
        // El vector 0 para el buzón y el enlace; los demás, uno por cola.
        r.cambiar32(IVAR_MISC, 0xff, 0x80);
        for q in 0..a.colas() {
            let v = a.vector(q) | 0x80;
            let registro = 0x120 + usize::from(q >> 1) * 4;
            let base = 16 * u32::from(q & 1);
            r.cambiar32(registro, 0xff << base | 0xff << (base + 8), v << base | v << (base + 8));
        }
        for v in 0..a.vectores.min(3) {
            // Pasos de 2,048 µs en los bits 3 a 11; el bit 31 no toca el contador.
            r.escribir32(0x820 + v as usize * 4, 31 << 3 | 0x8000_0000);
        }
        r.escribir32(EICR, 7);
        r.escribir32(EIMS, (1u32 << a.vectores.min(3)) - 1);
        Ok(())
    }

    fn parar(&mut self, _diario: &mut Diario) {
        if !self.ausente() {
            self.apagar_colas();
        }
    }

    fn ausente(&self) -> bool {
        self.regs.ausente(STATUS)
    }

    fn cola_tx(&self, cola: u16, cabeza: u32) {
        self.regs.escribir32(tx(usize::from(cola), 0x18), cabeza);
    }

    fn cola_rx(&self, cola: u16, ultimo: u32) {
        self.regs.escribir32(rx(usize::from(cola), 0x18), ultimo);
    }

    fn sucesos(&mut self, _diario: &mut Diario) -> Sucesos {
        let causas = self.regs.leer32(EICR);
        if causas != u32::MAX {
            self.regs.escribir32(EICR, causas);
        }
        let mut s = Sucesos { enlace: true, ..Sucesos::default() };
        if self.buzon.visto(&self.regs, REINICIO_EN_CURSO) {
            s.reiniciar = Some((Nivel::Funcion, String::from("la función física se reinicia")));
        }
        s
    }

    fn habilitar(&mut self, vector: u32) {
        if vector < 3 {
            self.regs.escribir32(EIMS, 1 << vector);
        }
    }

    fn enlace(&mut self, _diario: &mut Diario) -> EstadoEnlace {
        let l = self.regs.leer32(LINKS);
        if self.colgada || l == u32::MAX || l & 0x4000_0000 == 0 {
            return EstadoEnlace::default();
        }
        let rara = l & 0x0800_0000 != 0;
        let velocidad = match l >> 28 & 3 {
            3 if rara && self.tiene_rss() => 2_500,
            3 => 10_000,
            2 => 1_000,
            1 if rara && matches!(self.id, 0x1565 | 0x1564) => 5_000,
            1 => 100,
            _ => 10,
        };
        EstadoEnlace { arriba: true, velocidad, duplex: 2 }
    }

    fn periodico(&mut self, diario: &mut Diario) -> Sucesos {
        let mut s = Sucesos::default();
        if self.buzon.visto(&self.regs, REINICIO_EN_CURSO) {
            s.reiniciar = Some((Nivel::Funcion, String::from("la función física se reinicia")));
        } else if self.colgada {
            diario.avisar("la función física no responde; se vuelve a intentar");
            s.reiniciar = Some((Nivel::Funcion, String::from("se perdió la función física")));
        }
        s
    }

    fn filtrar(&mut self, c: &Config, diario: &mut Diario) -> Result<(), Fallo> {
        if !mac_valida(&c.mac) {
            return Err(Fallo::nuevo(Causa::Argumento, "una MAC que no sirve como propia"));
        }
        let x = self.programar_filtro(c, diario);
        if let Err(f) = &x {
            self.colgada = f.causa == Causa::PlazoVencido;
        }
        x
    }

    fn contar(&mut self, c: &mut Contadores) {
        // La física no le cuenta errores a la virtual: solo lo que ve el programa.
        c.otros.clear();
        c.otros.push((String::from("buzón: versión"), u64::from(self.api)));
    }

    fn describir(&self) -> String {
        format!("VFSTATUS {:#010x}, VFLINKS {:#010x}, buzón versión {}\n", self.regs.leer32(STATUS), self.regs.leer32(LINKS), self.api)
    }
}
