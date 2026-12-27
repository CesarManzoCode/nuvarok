//! Los falcon: los procesadores chicos que corren el microcódigo de cada motor
//! (PMU, SEC2, NVDEC, FECS, GPCCS). Aquí se reinician, se les carga código por
//! registros y se arrancan. Registros: I-128.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

/// Desde aquí, una dirección de la DMEM de SEC2 cae en su EMEM.
pub const EMEM: u32 = 0x0100_0000;

/// Cómo se le dice a cada falcon en qué bloque de instancia trabaja.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Union {
    Ninguna,
    /// PMU de Maxwell 2 y GP100: su estado se lee por el puerto de depuración.
    PmuVieja,
    Pmu,
    Normal,
}

#[derive(Clone, Copy, Debug)]
pub struct Falcon {
    pub nombre: &'static str,
    pub base: usize,
    /// Bit en `NV_PMC_ENABLE`.
    reinicio: Option<u32>,
    /// Tiene su propio registro de reinicio.
    propio: bool,
    /// Dónde dice si es una pieza de producción o de depuración.
    depuracion: usize,
    union: Union,
}

/// Un motor de la tabla del chip (`NV_PTOP_DEVICE_INFO`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Aparato {
    pub tipo: u32,
    pub instancia: u32,
    pub base: usize,
    pub lista: Option<u32>,
    pub motor: Option<u32>,
    pub reinicio: Option<u32>,
    pub falla: Option<u32>,
}

pub const TIPO_GRAFICOS: u32 = 0;
pub const TIPO_SEC2: u32 = 0x0d;
pub const TIPO_NVENC: u32 = 0x0e;
pub const TIPO_NVDEC: u32 = 0x10;

/// Los motores que el chip dice tener.
pub fn aparatos(regs: &Registros) -> Vec<Aparato> {
    let mut lista = Vec::new();
    let nuevo = Aparato { tipo: u32::MAX, ..Aparato::default() };
    let mut a = nuevo;
    for i in 0..64usize {
        let d = regs.leer32(0x02_2700 + i * 4);
        match d & 3 {
            1 => {
                a.instancia = (d & 0x3c00_0000) >> 26;
                a.base = (d & 0x00ff_f000) as usize;
                if d & 4 != 0 {
                    a.falla = Some((d & 0x3f8) >> 3);
                }
            }
            2 => {
                if d & 0x20 != 0 {
                    a.motor = Some((d & 0x3c00_0000) >> 26);
                }
                if d & 0x10 != 0 {
                    a.lista = Some((d & 0x01e0_0000) >> 21);
                }
                if d & 0x04 != 0 {
                    a.reinicio = Some((d & 0x3e00) >> 9);
                }
            }
            3 => a.tipo = (d & 0x7fff_fffc) >> 2,
            _ => continue,
        }
        if d & 0x8000_0000 == 0 {
            lista.push(a);
            a = nuevo;
        }
    }
    lista
}

impl Falcon {
    /// El PMU: `vieja` en Maxwell 2 y GP100, que lo reinician desde PMC.
    pub fn pmu(vieja: bool) -> Falcon {
        Falcon {
            nombre: "PMU",
            base: 0x10_a000,
            reinicio: vieja.then_some(13),
            propio: !vieja,
            depuracion: 0xc08,
            union: if vieja { Union::PmuVieja } else { Union::Pmu },
        }
    }

    pub fn sec2(a: &Aparato) -> Falcon {
        Falcon { nombre: "SEC2", base: a.base, reinicio: a.reinicio, propio: true, depuracion: 0x408, union: Union::Normal }
    }

    pub fn nvdec(a: &Aparato) -> Falcon {
        Falcon { nombre: "NVDEC", base: a.base, reinicio: a.reinicio, propio: false, depuracion: 0xd00, union: Union::Ninguna }
    }

    /// FECS y GPCCS: los reinicia el motor de gráficos entero.
    pub fn de_graficos(nombre: &'static str, base: usize) -> Falcon {
        Falcon { nombre, base, reinicio: None, propio: false, depuracion: 0, union: Union::Ninguna }
    }

    pub fn leer(&self, regs: &Registros, d: usize) -> u32 {
        regs.leer32(self.base + d)
    }

    pub fn escribir(&self, regs: &Registros, d: usize, v: u32) {
        regs.escribir32(self.base + d, v);
    }

    fn cambiar(&self, regs: &Registros, d: usize, quitar: u32, poner: u32) {
        regs.cambiar32(self.base + d, quitar, poner);
    }

    /// Bytes de su memoria de código.
    pub fn codigo(&self, regs: &Registros) -> u32 {
        (self.leer(regs, 0x108) & 0x1ff) << 8
    }

    fn limpio(&self, regs: &Registros) -> Result<(), Fallo> {
        self.leer(regs, 0x040);
        espera::bits(&format!("{} no termina de limpiar su memoria", self.nombre), 10_000, 6, 0, || self.leer(regs, 0x10c))?;
        Ok(())
    }

    fn reiniciar_propio(&self, regs: &Registros) -> Result<(), Fallo> {
        if self.propio {
            self.cambiar(regs, 0x3c0, 1, 1);
            espera::pausa_us(10);
            self.cambiar(regs, 0x3c0, 1, 0);
            self.limpio(regs)?;
        }
        Ok(())
    }

    /// Lo deja recién encendido, sin nada corriendo.
    pub fn reiniciar(&self, regs: &Registros) -> Result<(), Fallo> {
        self.cambiar(regs, 0x048, 3, 0);
        self.escribir(regs, 0x014, u32::MAX);
        let bit = self.reinicio.map_or(0, |b| 1u32.checked_shl(b).unwrap_or(0));
        if bit != 0 {
            regs.cambiar32(0x00_0200, bit, 0);
            regs.asentar(0x00_0200);
        }
        self.reiniciar_propio(regs)?;
        // Encenderlo pasa otra vez por su reinicio propio, como al arrancar.
        self.reiniciar_propio(regs)?;
        if bit != 0 {
            regs.cambiar32(0x00_0200, bit, bit);
            regs.asentar(0x00_0200);
        }
        self.limpio(regs)?;
        // El falcon quiere saber en qué chip está.
        self.escribir(regs, 0x084, regs.leer32(0));
        Ok(())
    }

    /// Una pieza de depuración pide la otra firma.
    pub fn es_de_depuracion(&self, regs: &Registros) -> bool {
        self.leer(regs, self.depuracion) & 0x0010_0000 != 0
    }

    /// Le dice en qué bloque de instancia (VRAM) buscar sus páginas.
    pub fn unir(&self, regs: &Registros, inst: u64) -> Result<(), Fallo> {
        let valor = 1 << 30 | (inst >> 12) as u32;
        self.cambiar(regs, 0x048, 1, 1);
        match self.union {
            Union::Ninguna => return Err(Fallo::no_soportado(&format!("dar un espacio de direcciones a {}", self.nombre))),
            Union::PmuVieja | Union::Pmu => {
                for (d, v) in [(0xe00, 4), (0xe04, 0), (0xe08, 4), (0xe0c, 5), (0xe10, 6)] {
                    self.escribir(regs, d, v);
                }
                self.cambiar(regs, 0x090, 0x0001_0000, 0x0001_0000);
                self.escribir(regs, 0x480, valor);
            }
            Union::Normal => {
                self.cambiar(regs, 0x604, 7, 0);
                self.escribir(regs, 0x054, valor);
                self.cambiar(regs, 0x090, 0x0001_0000, 0x0001_0000);
                self.cambiar(regs, 0x0a4, 8, 8);
            }
        }
        let estado = |con_aviso: bool| -> u32 {
            if self.union == Union::PmuVieja {
                self.escribir(regs, 0x200, 0x30e);
                return (self.leer(regs, 0x20c) & 0x7000) >> 12;
            }
            if con_aviso && self.union == Union::Normal && self.leer(regs, 0x008) & 8 == 0 {
                return u32::MAX;
            }
            (self.leer(regs, 0x0dc) & 0x7000) >> 12
        };
        if !espera::hasta(10_000, || estado(true) == 5) {
            return Err(Fallo::plazo(&format!("{} no toma su espacio de direcciones (estado {})", self.nombre, estado(false))));
        }
        self.cambiar(regs, 0x004, 8, 8);
        self.cambiar(regs, 0x058, 2, 2);
        if !espera::hasta(10_000, || estado(false) == 0) {
            return Err(Fallo::plazo(&format!("{} no termina de tomar su espacio (estado {})", self.nombre, estado(false))));
        }
        Ok(())
    }

    /// Sin espacio de direcciones: solo lo que se le cargue.
    pub fn sin_espacio(&self, regs: &Registros) {
        self.cambiar(regs, 0x624, 0x80, 0x80);
        self.escribir(regs, 0x10c, 0);
    }

    /// Código en `donde` de su IMEM. `seguro`: solo corre si su firma vale.
    pub fn poner_codigo(&self, regs: &Registros, donde: u32, datos: &[u8], seguro: bool) {
        self.poner_codigo_con_etiqueta(regs, donde, donde >> 8, datos, seguro);
    }

    /// Lo mismo, con la dirección virtual (en trozos de 256 bytes) desde la que
    /// el falcon lo ve.
    pub fn poner_codigo_con_etiqueta(&self, regs: &Registros, donde: u32, etiqueta: u32, datos: &[u8], seguro: bool) {
        self.escribir(regs, 0x180, u32::from(seguro) << 28 | 1 << 24 | donde);
        for (i, bloque) in datos.chunks(0x100).enumerate() {
            self.escribir(regs, 0x188, etiqueta.wrapping_add(i as u32) & 0xffff);
            for p in palabras(bloque) {
                self.escribir(regs, 0x184, p);
            }
        }
    }

    /// Rellena la IMEM que quede hasta completar el último trozo de 256 bytes.
    pub fn completar_codigo(&self, regs: &Registros, largo: usize) {
        for _ in 0..(largo.next_multiple_of(0x100) - largo.next_multiple_of(4)) / 4 {
            self.escribir(regs, 0x184, 0);
        }
    }

    pub fn poner_datos(&self, regs: &Registros, donde: u32, datos: &[u8]) {
        let (orden, dato, base) = if donde >= EMEM { (0xac0, 0xac4, donde - EMEM) } else { (0x1c0, 0x1c4, donde) };
        self.escribir(regs, orden, 1 << 24 | base);
        for p in palabras(datos) {
            self.escribir(regs, dato, p);
        }
    }

    pub fn sacar_datos(&self, regs: &Registros, donde: u32, datos: &mut [u8]) {
        let (orden, dato, base) = if donde >= EMEM { (0xac0, 0xac4, donde - EMEM) } else { (0x1c0, 0x1c4, donde) };
        self.escribir(regs, orden, 1 << 25 | base);
        for p in datos.chunks_mut(4) {
            let v = self.leer(regs, dato).to_le_bytes();
            p.copy_from_slice(&v[..p.len()]);
        }
    }

    pub fn arrancar(&self, regs: &Registros) {
        let registro = if self.leer(regs, 0x100) & 0x40 != 0 { 0x130 } else { 0x100 };
        self.escribir(regs, registro, 2);
    }

    /// Corre lo cargado desde `entrada` hasta que se detenga, y da lo que dejó
    /// en su buzón.
    pub fn correr(&self, regs: &Registros, entrada: u32) -> Result<u32, Fallo> {
        self.escribir(regs, 0x040, 0xcafe_beef);
        self.escribir(regs, 0x104, entrada);
        self.escribir(regs, 0x100, 2);
        let detenido = espera::hasta(2_000_000, || self.leer(regs, 0x100) & 0x10 != 0);
        let buzon = self.leer(regs, 0x040);
        if !detenido {
            return Err(Fallo::plazo(&format!("{} no termina ({})", self.nombre, self.estado(regs))));
        }
        Ok(buzon)
    }

    /// Todo lo que dice de sí mismo, para un fallo.
    pub fn estado(&self, regs: &Registros) -> alloc::string::String {
        let mut texto = format!(
            "{} en {:#x}: control {:#010x}, buzones {:#010x} {:#010x}, avisos {:#010x}, seguridad {:#010x}",
            self.nombre,
            self.base,
            self.leer(regs, 0x100),
            self.leer(regs, 0x040),
            self.leer(regs, 0x044),
            self.leer(regs, 0x008),
            self.leer(regs, 0x240)
        );
        let pasos = (self.leer(regs, 0x148) >> 16 & 0xff).min(8);
        for i in 0..pasos {
            self.escribir(regs, 0x148, i);
            texto.push_str(&format!(", por {:#x}", self.leer(regs, 0x14c)));
        }
        texto
    }
}

/// Los bytes de cuatro en cuatro; el último trozo se completa con ceros.
fn palabras(datos: &[u8]) -> impl Iterator<Item = u32> + '_ {
    datos.chunks(4).map(|p| {
        let mut b = [0u8; 4];
        b[..p.len()].copy_from_slice(p);
        u32::from_le_bytes(b)
    })
}
