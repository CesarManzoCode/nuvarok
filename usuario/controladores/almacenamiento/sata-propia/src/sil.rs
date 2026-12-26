//! Silicon Image 3112, 3512 y 3114 (y sus copias en ATI): canales heredados
//! mapeados en memoria (BAR 5), con entradas de PRD de 32 bits.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::almacenamiento::{FalloOrden, RegistrosAta, Sentido};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Fallo};
use disco_ata::sata::{self, Scr};
use disco_ata::sff::{Canal, Sff};
use disco_ata::{Chip, Clase, Final, Tarea};

/// Desplazamientos de cada puerto en el BAR 5.
struct Mapa {
    tf: usize,
    control: usize,
    motor: usize,
    motor2: usize,
    fifo: usize,
    scr: usize,
    modo: usize,
    sfis: usize,
}

const MAPA: [Mapa; 4] = [
    Mapa { tf: 0x80, control: 0x8a, motor: 0x0, motor2: 0x10, fifo: 0x40, scr: 0x100, modo: 0xb4, sfis: 0x14c },
    Mapa { tf: 0xc0, control: 0xca, motor: 0x8, motor2: 0x18, fifo: 0x44, scr: 0x180, modo: 0xf4, sfis: 0x1cc },
    Mapa { tf: 0x280, control: 0x28a, motor: 0x200, motor2: 0x210, fifo: 0x240, scr: 0x300, modo: 0x2b4, sfis: 0x34c },
    Mapa { tf: 0x2c0, control: 0x2ca, motor: 0x208, motor2: 0x218, fifo: 0x244, scr: 0x380, modo: 0x2f4, sfis: 0x3cc },
];
const LARGO_BAR: usize = 0x400;

struct CanalSil {
    r: Registros,
    n: usize,
}

impl CanalSil {
    fn mapa(&self) -> &'static Mapa {
        &MAPA[self.n & 3]
    }
}

impl Canal for CanalSil {
    fn leer(&self, registro: u8) -> u8 {
        self.r.leer8(self.mapa().tf + usize::from(registro & 7))
    }
    fn escribir(&self, registro: u8, valor: u8) {
        self.r.escribir8(self.mapa().tf + usize::from(registro & 7), valor);
    }
    fn leer_dato(&self) -> u16 {
        self.r.leer16(self.mapa().tf)
    }
    fn escribir_dato(&self, valor: u16) {
        self.r.escribir16(self.mapa().tf, valor);
    }
    fn estado_alterno(&self) -> u8 {
        self.r.leer8(self.mapa().control)
    }
    fn control(&self, valor: u8) {
        self.r.escribir8(self.mapa().control, valor);
    }
    fn hay_dma(&self) -> bool {
        true
    }
    fn dma_preparar(&self, tabla: u32, _al_leer: bool) {
        let m = self.mapa();
        self.r.escribir8(m.motor2, 0);
        self.r.escribir32(m.motor + 4, tabla);
        let e = self.r.leer8(m.motor + 2);
        self.r.escribir8(m.motor + 2, e | 0x06);
    }
    fn dma_arrancar(&self, al_leer: bool) {
        // Las transferencias grandes solo funcionan arrancadas por el segundo juego.
        self.r.escribir8(self.mapa().motor2, if al_leer { 0x09 } else { 0x01 });
    }
    fn dma_parar(&self) {
        self.r.escribir8(self.mapa().motor2, 0);
    }
    fn dma_estado(&self) -> u8 {
        self.r.leer8(self.mapa().motor + 2)
    }
    fn cuenta_prd(&self, largo: u32) -> u32 {
        largo
    }
}

impl Scr for CanalSil {
    fn estado(&self) -> u32 {
        self.r.leer32(self.mapa().scr + 4)
    }
    fn control(&self, valor: u32) {
        self.r.escribir32(self.mapa().scr, valor);
    }
    fn borrar_errores(&self) {
        self.r.escribir32(self.mapa().scr + 8, 0xffff_ffff);
    }
}

/// Discos de Seagate que corrompen datos en un 3112 si no se parte en 15 sectores.
const MOD15: &[&str] = &[
    "ST320012AS", "ST330013AS", "ST340017AS", "ST360015AS", "ST380023AS", "ST3120023AS", "ST340014ASL",
    "ST360014ASL", "ST380011ASL", "ST3120022ASL", "ST3160021ASL", "TOSHIBA MK2561GSYN",
];

#[derive(Default, Clone, Copy)]
struct Puerto {
    habia: bool,
    maximo: u32,
}

pub struct Sil {
    aparato: Aparato,
    canales: Vec<Sff<CanalSil>>,
    puertos: [Puerto; 4],
    id: u16,
    es3112: bool,
}

impl Sil {
    pub fn nuevo(aparato: Aparato, fabricante: u16, id: u16) -> Result<Sil, Fallo> {
        let cuantos = if id == 0x3114 { 4 } else { 2 };
        let es3112 = matches!((fabricante, id), (0x1095, 0x3112 | 0x0240) | (0x1002, _));
        let dma = Dma::nuevo(&aparato, 32)?;
        let mut canales = Vec::new();
        for n in 0..cuantos {
            let r = Registros::bar(&aparato, 5, LARGO_BAR)?;
            canales.push(Sff::nuevo(CanalSil { r, n }, Some(&dma))?);
        }
        let s = Sil { aparato, canales, puertos: [Puerto { habia: false, maximo: 256 }; 4], id, es3112 };
        s.iniciar()?;
        s.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        Ok(s)
    }

    fn iniciar(&self) -> Result<(), Fallo> {
        // El umbral de la FIFO va según la línea de caché (registro 0x0C).
        let linea = Capacidades::de(&self.aparato).leer8(0x0c)?;
        for c in &self.canales {
            let r = &c.canal.r;
            let m = c.canal.mapa();
            if linea != 0 {
                let v = u16::from(linea >> 3) + 1;
                r.escribir16(m.fifo, v << 8 | v);
            }
            // Errata de R_ERR al activar el DMA en 3512 y 3114.
            if !self.es3112 && r.leer32(m.sfis) & 3 == 1 {
                r.cambiar32(m.sfis, 3, 0);
            }
        }
        // Con cuatro puertos, repartir las interrupciones entre los dos pares.
        if let Some(c) = self.canales.get(2) {
            c.canal.r.cambiar32(MAPA[2].motor, 0, 1 << 1);
        }
        Ok(())
    }

    fn canal(&self, puerto: usize) -> Result<&Sff<CanalSil>, FalloOrden> {
        self.canales.get(puerto).ok_or_else(|| FalloOrden::from(Fallo::ausente("el puerto")))
    }
}

impl Chip for Sil {
    fn puertos(&self) -> usize {
        self.canales.len()
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        let Some(c) = self.canales.get(puerto) else { return Ok(Clase::Nada) };
        let hay = sata::reiniciar(&c.canal);
        let clase = if hay { c.detectar(false)? } else { Clase::Nada };
        if let Some(p) = self.puertos.get_mut(puerto) {
            p.habia = hay;
        }
        Ok(clase)
    }

    fn orden(&mut self, puerto: usize, tarea: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        self.canal(puerto)?.orden(false, tarea, datos)
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        self.canal(puerto)?.paquete(false, cdb, sentido, datos, dma, plazo_ms)
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], _clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        let modelo = ata::identificar::texto_ata(identificacion, 27, 47);
        let mut tope = 6;
        let mut maximo = 256;
        if self.es3112 && MOD15.contains(&modelo.as_str()) {
            maximo = 15;
            notas.push(String::from("disco con la errata mod15: órdenes de 15 sectores"));
        }
        if modelo == "Maxtor 4D060H3" {
            tope = 5;
        }
        let Some(c) = self.canales.get(puerto) else { return notas };
        for codigo in sata::modos(identificacion, tope) {
            if let Err(f) = c.orden(false, &sata::tarea_modo(codigo), &mut []) {
                notas.push(format!("modo {:#04x} no aceptado: {}", codigo, f));
            }
        }
        // El modo del chip: 3 es UDMA (bits 0-1 para el único aparato).
        c.canal.r.cambiar32(c.canal.mapa().modo, 0x33, 3);
        if let Some(p) = self.puertos.get_mut(puerto) {
            p.maximo = maximo;
        }
        notas
    }

    fn usa_dma(&self, _puerto: usize) -> bool {
        true
    }

    fn maximo_sectores(&self, puerto: usize) -> u32 {
        self.puertos.get(puerto).map_or(256, |p| p.maximo)
    }

    fn sin_trim(&self, _puerto: usize) -> bool {
        true
    }

    fn cambios(&mut self) -> Vec<usize> {
        (0..self.canales.len()).filter(|&i| sata::presente(&self.canales[i].canal) != self.puertos[i].habia).collect()
    }

    fn enchufable(&self, _puerto: usize) -> bool {
        true
    }

    fn velocidad(&self, puerto: usize) -> u32 {
        self.canales.get(puerto).map_or(0, |c| sata::velocidad(c.canal.estado()))
    }

    fn ausente(&self) -> bool {
        Capacidades::de(&self.aparato).leer16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        format!("Silicon Image {:04x}, {} puertos", self.id, self.canales.len())
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.iniciar()?;
        Ok(true)
    }
}
