//! Las colas de mensajes (MPI): la memoria, las tablas que el firmware lee, el
//! envío y la recogida.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use controlador::Fallo;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use controlador::pci::{Coherente, Dma, Registros, dma};

use crate::registros::{Tarjeta, msgu, orden, tabla, vuelve};

/// Elementos de cada cola.
const ELEMENTOS: u32 = 1024;
/// Carga más larga de un mensaje (128 menos la cabecera).
pub const CARGA: usize = 124;
const BYTES_SUCESOS: usize = 128 * 1024;

pub type Mensaje = [u8; CARGA];

/// BAR de PCI de cada BAR «lógico» del firmware.
const BARS: [u32; 4] = [0, 2, 4, 5];

/// El BAR lógico que nombra el desplazamiento de un BAR en la configuración.
fn logico(v: u32) -> usize {
    match v {
        0x18 | 0x1c => 1,
        0x20 => 2,
        0x24 => 3,
        _ => 0,
    }
}

pub struct Tabla {
    pub firmware: u32,
    pub maximo_ordenes: u32,
    pub maximo_sgl: u32,
}

pub struct Mpi {
    bars: [Option<Registros>; 4],
    pub tarjeta: Tarjeta,
    elemento: usize,
    entrada: Coherente,
    entrada_ci: Coherente,
    salida: Coherente,
    salida_pi: Coherente,
    sucesos: Coherente,
    sucesos_pcs: Coherente,
    pi: u32,
    ci: u32,
    /// (BAR lógico, desplazamiento) del índice que escribe el anfitrión.
    reg_pi: (usize, usize),
    reg_ci: (usize, usize),
    /// BAR lógico y lugar de la tabla principal.
    principal: (usize, usize),
    estado_general: usize,
    lista: bool,
}

impl Mpi {
    pub fn nuevo(aparato: &Aparato, dma: &Dma, tarjeta: Tarjeta) -> Result<Mpi, Fallo> {
        let bars = BARS.map(|n| Registros::bar(aparato, n, 4).ok());
        if bars[0].as_ref().is_none_or(|r| r.largo() < msgu::REINICIO_SUAVE + 4) {
            return Err(Fallo::protocolo("el BAR 0 del controlador falta o es demasiado chico"));
        }
        let elemento = if tarjeta.spc { 64 } else { 128 };
        let bytes = ELEMENTOS as usize * elemento;
        Ok(Mpi {
            bars,
            tarjeta,
            elemento,
            entrada: dma.coherente(bytes)?,
            entrada_ci: dma.coherente(64)?,
            salida: dma.coherente(bytes)?,
            salida_pi: dma.coherente(64)?,
            sucesos: dma.coherente(BYTES_SUCESOS)?,
            sucesos_pcs: dma.coherente(BYTES_SUCESOS)?,
            pi: 0,
            ci: 0,
            reg_pi: (0, 0),
            reg_ci: (0, 0),
            principal: (0, 0),
            estado_general: 0,
            lista: false,
        })
    }

    /// Lee un registro; todo unos si no se puede.
    pub fn leer(&self, bar: usize, d: usize) -> u32 {
        match self.bars.get(bar).and_then(Option::as_ref) {
            Some(r) if d & 3 == 0 && d + 4 <= r.largo() => r.leer32(d),
            _ => u32::MAX,
        }
    }

    pub fn escribir(&self, bar: usize, d: usize, v: u32) {
        if let Some(r) = self.bars.get(bar).and_then(Option::as_ref)
            && d & 3 == 0
            && d + 4 <= r.largo()
        {
            r.escribir32(d, v);
        }
    }

    pub fn timbre(&self) -> usize {
        if self.tarjeta.spc { msgu::TIMBRE_AL_CHIP_SPC } else { msgu::TIMBRE_AL_CHIP }
    }

    fn exigir_lugar(&self, bar: usize, d: usize, largo: usize) -> Result<(), Fallo> {
        match self.bars.get(bar).and_then(Option::as_ref) {
            Some(r) if d & 3 == 0 && d.checked_add(largo).is_some_and(|f| f <= r.largo()) => Ok(()),
            _ => Err(Fallo::protocolo(format!("el firmware pone una tabla fuera de sus registros: BAR lógico {}, {:#x}", bar, d))),
        }
    }

    /// Busca la tabla principal y la de estado.
    pub fn ubicar(&mut self) -> Result<(), Fallo> {
        let v = self.leer(0, msgu::SCRATCH_0);
        let (bar, base) = (logico(v >> 26), (v & 0x03ff_ffff) as usize);
        self.exigir_lugar(bar, base, 0xa4)?;
        let general = base.saturating_add((self.leer(bar, base + tabla::ESTADO_GENERAL) & 0xff_ffff) as usize);
        self.exigir_lugar(bar, general, 4)?;
        self.principal = (bar, base);
        self.estado_general = general;
        Ok(())
    }

    fn estado_mpi(&self) -> u32 {
        self.leer(self.principal.0, self.estado_general)
    }

    fn timbre_hecho(&self, bits: u32) -> Result<(), Fallo> {
        self.escribir(0, self.timbre(), bits);
        let hecho = espera::hasta(30_000_000, || self.leer(0, self.timbre()) & bits == 0);
        if hecho { Ok(()) } else { Err(Fallo::protocolo(format!("el firmware no atendió el timbre {:#x}", bits))) }
    }

    /// Escribe las tablas y da las colas al firmware.
    pub fn armar(&mut self) -> Result<Tabla, Fallo> {
        self.ubicar()?;
        let (bar, base) = self.principal;
        let spc = self.tarjeta.spc;
        let entrada = base.saturating_add((self.leer(bar, base + tabla::COLAS_ENTRADA) & 0xff_ffff) as usize);
        let salida = base.saturating_add((self.leer(bar, base + tabla::COLAS_SALIDA) & 0xff_ffff) as usize);
        self.exigir_lugar(bar, entrada, 0x20)?;
        self.exigir_lugar(bar, salida, 0x24)?;
        let leida = Tabla {
            firmware: self.leer(bar, base + tabla::REVISION_FIRMWARE),
            maximo_ordenes: self.leer(bar, base + tabla::MAXIMO_ORDENES),
            maximo_sgl: self.leer(bar, base + tabla::MAXIMO_SGL),
        };
        for c in [&self.entrada, &self.entrada_ci, &self.salida, &self.salida_pi, &self.sucesos, &self.sucesos_pcs] {
            c.poner_cero(0, c.largo());
        }
        self.pi = 0;
        self.ci = 0;
        let w = |d: usize, v: u32| self.escribir(bar, d, v);
        let direccion = |d: usize, c: &Coherente| {
            w(d, (c.bus() >> 32) as u32);
            w(d + 4, c.bus() as u32);
        };
        if spc {
            for n in 0..11 {
                w(base + 0x24 + n * 4, 0);
            }
        }
        direccion(base + tabla::REGISTRO_SUCESOS, &self.sucesos);
        w(base + tabla::REGISTRO_SUCESOS + 8, BYTES_SUCESOS as u32);
        w(base + tabla::REGISTRO_SUCESOS + 12, 0x01);
        direccion(base + tabla::REGISTRO_PCS, &self.sucesos_pcs);
        w(base + tabla::REGISTRO_PCS + 8, BYTES_SUCESOS as u32);
        w(base + tabla::REGISTRO_PCS + 12, if spc { 0x01 } else { 0x03 });
        w(base + tabla::AVISO_FATAL, 0x01);
        if !spc {
            w(base + tabla::CRC_SUCESOS, 1 << 16);
            let luces = self.leer(bar, base + tabla::LUCES);
            w(base + tabla::LUCES, luces & 0xcfff_ffff | 0x2000_0000);
            let mut puerto = self.leer(bar, base + tabla::RECUPERAR_PUERTO) & 0xffff_0000 | 50;
            if matches!(self.tarjeta.aparato, 0x8006) {
                puerto = puerto & 0xffff | 0x0064_0000;
            }
            w(base + tabla::RECUPERAR_PUERTO, puerto);
        }
        let medida = ELEMENTOS | (self.elemento as u32) << 16;
        w(entrada, medida);
        direccion(entrada + 0x04, &self.entrada);
        direccion(entrada + 0x0c, &self.entrada_ci);
        w(salida, medida | 1 << 30);
        direccion(salida + 0x04, &self.salida);
        direccion(salida + 0x0c, &self.salida_pi);
        w(salida + 0x1c, if spc { 10 << 16 } else { 0 });
        self.reg_pi = (logico(self.leer(bar, entrada + 0x14)), self.leer(bar, entrada + 0x18) as usize);
        self.reg_ci = (logico(self.leer(bar, salida + 0x14)), self.leer(bar, salida + 0x18) as usize);
        self.exigir_lugar(self.reg_pi.0, self.reg_pi.1, 4)?;
        self.exigir_lugar(self.reg_ci.0, self.reg_ci.1, 4)?;
        dma::publicar();
        if spc && !matches!(self.tarjeta.aparato, 0x8081 | 0x0042) {
            self.ajustar_phys_spc()?;
        }
        self.timbre_hecho(msgu::TABLA_TOMAR)?;
        let iniciado = espera::hasta(5_000_000, || self.estado_mpi() & tabla::ESTADO_MPI_MASCARA == tabla::MPI_INICIADO);
        let estado = self.estado_mpi();
        if !iniciado || estado >> 16 != 0 {
            return Err(Fallo::protocolo(format!("el firmware no inició las colas: estado {:#x}", estado)));
        }
        if spc {
            self.escribir(1, 0x33c0, 0x1);
            self.escribir(1, 0x33c4, 0x0);
        } else {
            espera::pausa_ms(500);
        }
        self.lista = true;
        Ok(leida)
    }

    /// Le quita las colas al firmware.
    pub fn desarmar(&mut self) -> Result<(), Fallo> {
        self.lista = false;
        self.ubicar()?;
        self.timbre_hecho(msgu::TABLA_SOLTAR)?;
        if espera::hasta(5_000_000, || self.estado_mpi() & tabla::ESTADO_MPI_MASCARA == tabla::MPI_SIN_INICIAR) {
            Ok(())
        } else {
            Err(Fallo::protocolo(format!("el firmware no soltó las colas: estado {:#x}", self.estado_mpi())))
        }
    }

    /// Las colas dejan de usarse (el chip se va a reiniciar).
    pub fn cerrar(&mut self) {
        self.lista = false;
    }

    /// Corre la ventana del BAR 4 de los SPC.
    pub fn correr_ventana(&self, a: u32) -> Result<(), Fallo> {
        const TRADUCCION: usize = 0x3258;
        self.escribir(1, TRADUCCION, a);
        if espera::hasta(1_000_000, || self.leer(1, TRADUCCION) == a) {
            Ok(())
        } else {
            Err(Fallo::protocolo(format!("la ventana del BAR 4 no llegó a {:#x}", a)))
        }
    }

    /// Ajustes de los phys de los SPC sueltos: 6 Gb/s con SSC y el intervalo
    /// de reintento de apertura.
    fn ajustar_phys_spc(&self) -> Result<(), Fallo> {
        for (ventana, primero) in [(0x0003_0000, 0), (0x0004_0000, 4)] {
            self.correr_ventana(ventana)?;
            for i in primero..primero + 4 {
                self.escribir(2, 0x1074 + 0x4000 * (i - primero), 0x8000_1501);
            }
        }
        self.leer(2, 0xd8);
        self.escribir(2, 0xd8, 0x8000_c016);
        for (ventana, primero) in [(0x0003_0000, 0), (0x0004_0000, 4)] {
            self.correr_ventana(ventana)?;
            for i in primero..primero + 4 {
                self.escribir(2, 0x30b4 + 0x4000 * (i - primero), 119);
            }
        }
        self.correr_ventana(0)
    }

    /// Deja un mensaje en la cola de entrada y avisa.
    pub fn meter(&mut self, opc: u32, carga: &[u8]) -> Result<(), FalloOrden> {
        if !self.lista {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "las colas del controlador no están armadas"));
        }
        let sigue = (self.pi + 1) % ELEMENTOS;
        if sigue == self.entrada_ci.leer32(0) {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la cola de entrada está llena"));
        }
        let lugar = self.pi as usize * self.elemento;
        let largo = carga.len().min(self.elemento - 4);
        self.entrada.poner_cero(lugar, self.elemento);
        self.entrada.copiar_a(lugar + 4, carga.get(..largo).unwrap_or(&[]));
        // Válido, un elemento, cola de respuesta 0, categoría 2.
        self.entrada.escribir::<u32>(lugar, 1 << 31 | 1 << 24 | 2 << 12 | (opc & 0xfff));
        dma::publicar();
        self.pi = sigue;
        self.escribir(self.reg_pi.0, self.reg_pi.1, self.pi);
        Ok(())
    }

    /// El siguiente mensaje de la cola de salida, con su código.
    pub fn sacar(&mut self) -> Option<(u32, Mensaje)> {
        if !self.lista {
            return None;
        }
        // Tope para no quedarse dando vueltas si el índice viene mal.
        for _ in 0..ELEMENTOS {
            let pi = self.salida_pi.leer32(0);
            if pi == self.ci || pi >= ELEMENTOS {
                return None;
            }
            dma::recoger();
            let lugar = self.ci as usize * self.elemento;
            let cabecera = self.salida.leer32(lugar);
            let opc = cabecera & 0xfff;
            let elementos = (cabecera >> 24 & 0x1f).max(1);
            let valido = cabecera >> 31 != 0 && opc != vuelve::SALTAR;
            let mut m = [0u8; CARGA];
            if valido {
                let largo = CARGA.min(self.elemento - 4);
                if let Some(d) = m.get_mut(..largo) {
                    self.salida.copiar_de(lugar + 4, d);
                }
            }
            self.ci = (self.ci + elementos) % ELEMENTOS;
            self.escribir(self.reg_ci.0, self.reg_ci.1, self.ci);
            if valido {
                return Some((opc, m));
            }
        }
        None
    }

    /// Habilita o calla la interrupción del vector 0 (o la línea).
    pub fn interrupciones(&self, si: bool, linea: bool) {
        if self.tarjeta.spc {
            if si {
                self.escribir(0, msgu::ODCR_SPC, if linea { u32::MAX } else { 1 });
                if linea {
                    self.escribir(0, msgu::ODMR_SPC, 0);
                }
            } else if linea {
                self.escribir(0, msgu::ODMR_SPC, u32::MAX);
            }
            return;
        }
        match (si, linea) {
            (true, false) => self.escribir(0, msgu::ODMR_CLR, 1),
            (false, false) => self.escribir(0, msgu::ODMR, 1),
            (true, true) => {
                self.escribir(0, msgu::ODMR, 0);
                self.escribir(0, msgu::ODCR, u32::MAX);
            }
            (false, true) => self.escribir(0, msgu::ODMR_CLR, u32::MAX),
        }
    }

    /// Todo callado (al reiniciar).
    pub fn callar(&self) {
        if self.tarjeta.spc {
            self.escribir(0, msgu::ODMR_SPC, u32::MAX);
        } else {
            self.escribir(0, msgu::ODMR, u32::MAX);
            self.escribir(0, msgu::ODMR_U, u32::MAX);
        }
    }

    /// El código de «registrar aparato», «atendido», etc., de la generación.
    pub fn codigo_registrar(&self) -> u32 {
        if self.tarjeta.spc { orden::REGISTRAR_SPC } else { orden::REGISTRAR_SPCV }
    }

    pub fn codigo_atendido(&self) -> u32 {
        if self.tarjeta.spc { orden::ATENDIDO_SPC } else { orden::ATENDIDO_SPCV }
    }

    /// El firmware en error, con sus registros.
    pub fn fatal(&self) -> Option<String> {
        let s: [u32; 4] = [msgu::SCRATCH_0, msgu::SCRATCH_1, msgu::SCRATCH_2, msgu::SCRATCH_3].map(|d| self.leer(0, d));
        if s[1] == u32::MAX {
            return None;
        }
        let parte = |d: u32| s[1] >> d & 3 == 2;
        let mal = if self.tarjeta.spc {
            s[1] & 3 == 2 || s[2] & 3 == 2
        } else {
            parte(0) || parte(2) || parte(10) || parte(12) || s[1] >> 4 & 7 == 7
        };
        mal.then(|| format!("el firmware cayó: scratch {:08x} {:08x} {:08x} {:08x}", s[0], s[1], s[2], s[3]))
    }

    pub fn ausente(&self) -> bool {
        self.leer(0, msgu::SCRATCH_1) == u32::MAX
    }
}
