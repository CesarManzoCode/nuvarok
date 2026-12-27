//! Las colas en memoria: EQ (sucesos), CQ (terminaciones), envío y recepción,
//! las entradas de la MTT que las describen, la llave de memoria y el contexto
//! de las QP.
//!
//! Cada envío ocupa un hueco fijo de 4 bloques de 64 bytes (TXBB), así nunca
//! se parte al final del anillo. Los datos se copian a una cola de bytes
//! propia, que se libera en el mismo orden en que terminan los envíos.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::red::{ErrorTx, Suma, Trama};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros};
use controlador::Fallo;

use crate::arranque::Prestada;
use crate::hcr::{Ordenes, op, p8, p16, p32, p64};
use crate::recursos::{Equipo, Reparto};

const PAGINA: usize = 4096;
/// Entradas que caben en un `WRITE_MTT`.
const MTT_POR_BUZON: usize = 510;

/// Lo que hace falta para crear cosas en el aparato.
pub struct Mesa<'a> {
    pub o: &'a mut Ordenes,
    pub dma: &'a Dma,
    pub equipo: &'a Equipo,
    pub reparto: &'a mut Reparto,
    /// La de la función física; `None` en una virtual.
    pub prestada: Option<&'a Prestada>,
}

impl Mesa<'_> {
    /// Anota las páginas de `m` en la MTT y devuelve su dirección en la tabla.
    pub fn mtt(&mut self, m: &Coherente) -> Result<u64, Fallo> {
        let paginas = m.largo().div_ceil(PAGINA).max(1);
        let primera = self.reparto.mtt(self.o, paginas)?;
        match self.prestada {
            Some(p) => {
                for i in 0..paginas {
                    p.poner_mtt(primera + i as u32, self.equipo.mtt_entrada, m.bus_en(i * PAGINA))?;
                }
                publicar();
            }
            None => {
                let mut hecho = 0;
                while hecho < paginas {
                    let cuantas = (paginas - hecho).min(MTT_POR_BUZON);
                    let mut d = alloc::vec![0u8; 16 + cuantas * 8];
                    p64(&mut d, 0, u64::from(primera) + hecho as u64);
                    for i in 0..cuantas {
                        p64(&mut d, 16 + i * 8, m.bus_en((hecho + i) * PAGINA) | 1);
                    }
                    self.o.con_entrada(op::WRITE_MTT, 0, cuantas as u32, &d)?;
                    hecho += cuantas;
                }
            }
        }
        Ok(u64::from(primera) * self.equipo.mtt_entrada)
    }

    /// Una llave que ve toda la memoria del equipo tal cual (la limita la IOMMU).
    pub fn llave(&mut self) -> Result<u32, Fallo> {
        let n = self.reparto.mpt(self.o)?;
        let mut d = [0u8; 64];
        // Del programa (SW_OWNS), dirección física, región, lectura y escritura.
        p32(&mut d, 0x00, 0xf << 28 | 1 << 17 | 1 << 11 | 1 << 10 | 1 << 9 | 1 << 8);
        p32(&mut d, 0x08, n);
        p32(&mut d, 0x0c, 3 << 24 | self.equipo.pd);
        p64(&mut d, 0x18, u64::MAX);
        p32(&mut d, 0x38, 12);
        self.o.con_entrada(op::SW2HW_MPT, 0, n, &d)?;
        Ok(n >> 24 | n << 8)
    }
}

fn byte(m: &Coherente, d: usize) -> u8 {
    // SEGURIDAD: cualquier contenido es un `u8`.
    unsafe { m.leer::<u8>(d) }
}

fn be16(m: &Coherente, d: usize) -> u16 {
    u16::from_be_bytes([byte(m, d), byte(m, d + 1)])
}

fn be32(m: &Coherente, d: usize) -> u32 {
    u32::from_be(m.leer32(d))
}

/// El bit de propietario de una EQE o una CQE dice si es de esta vuelta.
fn es_nueva(dueno: u8, indice: u32, entradas: u32) -> bool {
    (dueno & 0x80 != 0) == (indice & entradas != 0)
}

/// Lo que trae un suceso.
pub struct Suceso {
    pub tipo: u8,
    pub subtipo: u8,
    pub dato: [u32; 3],
}

pub struct Eq {
    m: Coherente,
    pub numero: u32,
    entradas: u32,
    ci: u32,
    paso: usize,
    campos: usize,
    /// Su timbre dentro del BAR 2.
    timbre: usize,
}

impl Eq {
    pub fn crear(mesa: &mut Mesa<'_>, numero: u32, log: u32, vector: u8) -> Result<Eq, Fallo> {
        let entradas = 1u32 << log;
        let (paso, campos) = (mesa.equipo.eqe, mesa.equipo.eqe_campos);
        let m = mesa.dma.coherente((entradas as usize * paso).next_multiple_of(PAGINA))?;
        for i in 0..entradas as usize {
            m.escribir::<u8>(i * paso + campos + 31, 0x80);
        }
        let mtt = mesa.mtt(&m)?;
        let mut c = [0u8; 64];
        // Bien y armada.
        p32(&mut c, 0x00, 9 << 8);
        p8(&mut c, 0x0c, log as u8);
        p8(&mut c, 0x17, vector);
        p8(&mut c, 0x1b, (mtt >> 32) as u8);
        p32(&mut c, 0x1c, mtt as u32);
        mesa.o.con_entrada(op::SW2HW_EQ, 0, numero, &c)?;
        let timbre = numero as usize / 4 * PAGINA + 0x800 + 8 * (numero as usize % 4);
        Ok(Eq { m, numero, entradas, ci: 0, paso, campos, timbre })
    }

    pub fn siguiente(&mut self) -> Option<Suceso> {
        let base = (self.ci & (self.entradas - 1)) as usize * self.paso + self.campos;
        if !es_nueva(byte(&self.m, base + 31), self.ci, self.entradas) {
            return None;
        }
        recoger();
        let s = Suceso {
            tipo: byte(&self.m, base + 1),
            subtipo: byte(&self.m, base + 3),
            dato: [be32(&self.m, base + 4), be32(&self.m, base + 8), be32(&self.m, base + 12)],
        };
        self.ci = self.ci.wrapping_add(1);
        Some(s)
    }

    /// Dice hasta dónde se leyó y la vuelve a armar.
    pub fn timbre(&self, bar2: &Registros) {
        if self.timbre + 4 <= bar2.largo() {
            publicar();
            bar2.escribir32(self.timbre, (self.ci & 0x00ff_ffff | 1 << 31).to_be());
        }
    }
}

pub struct Cq {
    m: Coherente,
    registro: Coherente,
    pub numero: u32,
    entradas: u32,
    ci: u32,
    turno: u32,
    paso: usize,
    campos: usize,
}

impl Cq {
    pub fn crear(mesa: &mut Mesa<'_>, log: u32, eq: u32) -> Result<Cq, Fallo> {
        let entradas = 1u32 << log;
        let (paso, campos) = (mesa.equipo.cqe, mesa.equipo.cqe_campos);
        let m = mesa.dma.coherente((entradas as usize * paso).next_multiple_of(PAGINA))?;
        for i in 0..entradas as usize {
            m.escribir::<u8>(i * paso + campos + 31, 0x80);
        }
        let registro = mesa.dma.coherente(64)?;
        let mtt = mesa.mtt(&m)?;
        let numero = mesa.reparto.cq(mesa.o)?;
        let mut c = [0u8; 64];
        p32(&mut c, 0x0c, log << 24 | mesa.equipo.uar);
        p8(&mut c, 0x17, eq as u8);
        p8(&mut c, 0x1b, (mtt >> 32) as u8);
        p32(&mut c, 0x1c, mtt as u32);
        p64(&mut c, 0x38, registro.bus());
        mesa.o.con_entrada(op::SW2HW_CQ, 0, numero, &c)?;
        // Moderación: avisa a las 16 terminaciones o a los 8 µs.
        let mut mo = [0u8; 64];
        p16(&mut mo, 0x10, 8);
        p16(&mut mo, 0x12, 16);
        mesa.o.con_entrada(op::MODIFY_CQ, 1, numero, &mo)?;
        Ok(Cq { m, registro, numero, entradas, ci: 0, turno: 1, paso, campos })
    }

    /// Dónde está la próxima terminación, si ya llegó.
    fn mirar(&self) -> Option<usize> {
        let base = (self.ci & (self.entradas - 1)) as usize * self.paso + self.campos;
        if !es_nueva(byte(&self.m, base + 31), self.ci, self.entradas) {
            return None;
        }
        recoger();
        Some(base)
    }

    fn avanzar(&mut self) {
        self.ci = self.ci.wrapping_add(1);
    }

    fn guardar_ci(&self) {
        publicar();
        self.registro.escribir::<u32>(0, (self.ci & 0x00ff_ffff).to_be());
    }

    /// Llegó el suceso de esta CQ: el próximo armado es otro.
    pub fn avisada(&mut self) {
        self.turno = self.turno.wrapping_add(1);
    }

    /// Pide un suceso cuando haya otra terminación.
    pub fn armar(&self, bar2: &Registros, uar: usize) {
        if uar + 0x28 > bar2.largo() {
            return;
        }
        let ci = self.ci & 0x00ff_ffff;
        // Bits 29:28 el turno; 2 << 24: avisar con la próxima.
        let orden = (self.turno & 3) << 28 | 2 << 24;
        self.registro.escribir::<u32>(4, (orden | ci).to_be());
        publicar();
        let [a, b, c, d] = (orden | self.numero).to_be_bytes();
        let [e, f, g, h] = ci.to_be_bytes();
        bar2.escribir64(uar + 0x20, u64::from_ne_bytes([a, b, c, d, e, f, g, h]));
    }

    pub fn hay(&self) -> bool {
        self.mirar().is_some()
    }
}

/// Lo que dice una CQE con error.
fn texto_error(cq: &Cq, base: usize) -> alloc::string::String {
    format!(
        "terminación con error en la CQ {} (síndrome {:#04x}, del fabricante {:#04x})",
        cq.numero,
        byte(&cq.m, base + 27),
        byte(&cq.m, base + 26)
    )
}

const CQE_ERROR: u8 = 0x1e;

/// Bloques de 64 bytes por envío.
const BLOQUES: u32 = 4;
const HUECO: usize = 64 * BLOQUES as usize;
/// Segmentos de 16 bytes por hueco.
const SEGMENTOS: usize = HUECO / 16;
/// Lo más largo de las cabeceras que se segmentan.
pub const MAXIMA_CABECERA: usize = HUECO - 16 - 16 - 4;
/// Huecos que se dejan libres: el aparato lee por delante hasta 2 KiB y el
/// último terminado todavía no está sellado.
const MARGEN: usize = 12;
/// La cola de bytes de cada cola de envío.
const FIFO: usize = 2 << 20;

/// Qué hacer con una trama al enviarla.
#[derive(Clone, Copy, Default)]
pub struct Descargas {
    pub vlan: Option<u16>,
    pub suma_ip: bool,
    pub suma_l4: bool,
    /// `(mss, largo de las cabeceras)` para segmentar.
    pub segmentar: Option<(u16, usize)>,
    /// La dirección de destino, que una función virtual repite en la orden.
    pub destino: Option<[u8; 6]>,
}

/// Una cola de envío con su CQ.
pub struct Envios {
    m: Coherente,
    fifo: Coherente,
    /// El contexto pide un registro aunque la cola no reciba.
    _registro: Coherente,
    pub cq: Cq,
    pub qpn: u32,
    huecos: u32,
    /// Envíos puestos y terminados desde el principio.
    pub puestos: u64,
    pub hechos: u64,
    /// Bytes de la cola usados y soltados desde el principio.
    usado: u64,
    soltado: u64,
    /// Dónde quedó `usado` tras cada hueco.
    finales: Vec<u64>,
    pub errores: u64,
}

impl Envios {
    pub fn crear(mesa: &mut Mesa<'_>, puerto: u8, log_huecos: u32, eq: u32, llave_de_timbre: u8) -> Result<Envios, Fallo> {
        let huecos = 1u32 << log_huecos;
        let m = mesa.dma.coherente((huecos as usize * HUECO).next_multiple_of(PAGINA))?;
        let fifo = mesa.dma.coherente(FIFO)?;
        let registro = mesa.dma.coherente(64)?;
        let cq = Cq::crear(mesa, log_huecos, eq)?;
        let qpn = mesa.reparto.qps(mesa.o, 1)?;
        let mtt = mesa.mtt(&m)?;
        let mut c = Contexto::nuevo(mesa.equipo, puerto, qpn, cq.numero, llave_de_timbre);
        c.pila_de_envio(huecos * BLOQUES, 64);
        c.registro(registro.bus());
        c.levantar(mesa.o, qpn, mtt)?;
        // Los bloques empiezan sin dueño.
        for i in 0..huecos as usize * BLOQUES as usize {
            m.escribir::<u32>(i * 64, u32::MAX);
        }
        Ok(Envios {
            m,
            fifo,
            _registro: registro,
            cq,
            qpn,
            huecos,
            puestos: 0,
            hechos: 0,
            usado: 0,
            soltado: 0,
            finales: alloc::vec![0; huecos as usize],
            errores: 0,
        })
    }

    pub fn pendientes(&self) -> usize {
        (self.puestos - self.hechos) as usize
    }

    /// Pone `partes` (la trama, una detrás de otra) y avisa al aparato.
    pub fn poner(
        &mut self,
        bar2: &Registros,
        uar: usize,
        llave: u32,
        partes: &[&[u8]],
        d: &Descargas,
    ) -> Result<(), ErrorTx> {
        if self.pendientes() >= (self.huecos as usize).saturating_sub(MARGEN) {
            return Err(ErrorTx::ColaLlena);
        }
        let largo: usize = partes.iter().map(|p| p.len()).sum();
        let cabeceras = d.segmentar.map_or(0, |(_, h)| h);
        if cabeceras > MAXIMA_CABECERA || largo <= cabeceras || largo > FIFO / 4 {
            return Err(ErrorTx::Medida);
        }
        // Lo que no son cabeceras va seguido en la cola de bytes; si no entra
        // antes del final, se salta al principio.
        let datos = largo - cabeceras;
        let mut desde = self.usado.next_multiple_of(64);
        if desde as usize % FIFO + datos > FIFO {
            desde = desde.next_multiple_of(FIFO as u64);
        }
        let hasta = desde + datos as u64;
        if hasta - self.soltado > FIFO as u64 {
            return Err(ErrorTx::ColaLlena);
        }
        let inicio = desde as usize % FIFO;

        let hueco = (self.puestos % u64::from(self.huecos)) as usize;
        let base = hueco * HUECO;
        // Cabeceras dentro de la orden (segmentando) y el resto a la cola.
        let mut saltar = cabeceras;
        let mut en_orden = base + 20;
        let mut en_cola = inicio;
        for p in partes {
            let aqui = saltar.min(p.len());
            if aqui > 0 {
                self.m.copiar_a(en_orden, &p[..aqui]);
                en_orden += aqui;
                saltar -= aqui;
            }
            if aqui < p.len() {
                self.fifo.copiar_a(en_cola, &p[aqui..]);
                en_cola += p.len() - aqui;
            }
        }

        let mut segmento = 1;
        let opcode = match d.segmentar {
            Some((mss, h)) => {
                self.m.escribir::<u32>(base + 16, (u32::from(mss) << 16 | h as u32).to_be());
                segmento += (4 + h).div_ceil(16);
                // LSO, con el bit que pide ordenar.
                0x0e | 1 << 6
            }
            None => 0x0a,
        };
        let en = base + segmento * 16;
        self.m.escribir::<u32>(en + 4, llave.to_be());
        self.m.escribir::<u64>(en + 8, self.fifo.bus_en(inicio).to_be());
        publicar();
        self.m.escribir::<u32>(en, (datos as u32).to_be());
        // El resto del hueco son segmentos en línea vacíos.
        for s in segmento + 1..SEGMENTOS {
            self.m.poner_cero(base + s * 16 + 4, 12);
            self.m.escribir::<u32>(base + s * 16, 0x8000_0000u32.to_be());
        }

        // Pide terminación siempre; el chip pone las sumas que se pidan.
        let mut banderas = 3u32 << 2;
        if d.suma_ip {
            banderas |= 1 << 4;
        }
        if d.suma_l4 {
            banderas |= 1 << 5;
        }
        let mut inmediato = 0u32;
        if let Some(m) = d.destino {
            banderas |= u32::from(m[0]) << 24 | u32::from(m[1]) << 16;
            inmediato = u32::from_be_bytes([m[2], m[3], m[4], m[5]]);
        }
        let (tci, insertar) = match d.vlan {
            Some(t) => (t, 1u32 << 6),
            None => (0, 0),
        };
        self.m.escribir::<u32>(base + 4, (u32::from(tci) << 16 | insertar << 8 | SEGMENTOS as u32).to_be());
        self.m.escribir::<u32>(base + 8, banderas.to_be());
        self.m.escribir::<u32>(base + 12, inmediato.to_be());
        publicar();
        let posicion = (self.puestos.wrapping_mul(u64::from(BLOQUES))) as u32;
        let dueno = if posicion & (self.huecos * BLOQUES) != 0 { 1u32 << 31 } else { 0 };
        self.m.escribir::<u32>(base, (opcode | dueno).to_be());

        self.usado = hasta;
        self.finales[hueco] = hasta;
        self.puestos += 1;
        publicar();
        if uar + 0x18 <= bar2.largo() {
            bar2.escribir32(uar + 0x14, (self.qpn << 8).to_be());
        }
        Ok(())
    }

    /// Marca los bloques de un hueco terminado para que no parezcan nuevos.
    fn sellar(&self, envio: u64) {
        let base = (envio % u64::from(self.huecos)) as usize * HUECO;
        let posicion = envio.wrapping_mul(u64::from(BLOQUES)) as u32;
        let dueno = if posicion & (self.huecos * BLOQUES) != 0 { 1u32 << 31 } else { 0 };
        for b in 0..BLOQUES as usize {
            self.m.escribir::<u32>(base + b * 64, (0x7fff_ffff | dueno).to_be());
        }
    }

    /// Recoge las terminaciones.
    pub fn recoger(&mut self) -> Result<(), alloc::string::String> {
        let mut error = None;
        while let Some(base) = self.cq.mirar() {
            let opcode = byte(&self.cq.m, base + 31) & 0x1f;
            // El índice del bloque donde empezaba la última orden terminada.
            let hueco = (u32::from(be16(&self.cq.m, base + 24)) % (self.huecos * BLOQUES)) / BLOQUES;
            self.cq.avanzar();
            let desde = (self.hechos % u64::from(self.huecos)) as u32;
            let cuantos = u64::from((hueco + self.huecos - desde) % self.huecos) + 1;
            if cuantos > self.puestos - self.hechos {
                error = Some(format!("la cola de envío {} terminó algo que no se le dio", self.qpn));
                break;
            }
            for _ in 0..cuantos {
                if self.hechos > 0 {
                    self.sellar(self.hechos - 1);
                }
                self.soltado = self.finales[(self.hechos % u64::from(self.huecos)) as usize];
                self.hechos += 1;
            }
            if opcode == CQE_ERROR {
                self.errores = self.errores.saturating_add(1);
                error = Some(texto_error(&self.cq, base));
            }
        }
        self.cq.guardar_ci();
        match error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Una cola de recepción con su CQ: un búfer por descriptor.
pub struct Recepciones {
    /// Un bloque sin usar (la pila de envío de esta QP) y los descriptores.
    _m: Coherente,
    bufers: Coherente,
    registro: Coherente,
    pub cq: Cq,
    pub qpn: u32,
    entradas: u32,
    pub tam: usize,
    puestos: u32,
    pub errores: u64,
}

impl Recepciones {
    #[allow(clippy::too_many_arguments)]
    pub fn crear(
        mesa: &mut Mesa<'_>,
        puerto: u8,
        qpn: u32,
        log: u32,
        tam: usize,
        eq: u32,
        llave: u32,
        llave_de_timbre: u8,
    ) -> Result<Recepciones, Fallo> {
        let entradas = 1u32 << log;
        let m = mesa.dma.coherente((64 + entradas as usize * 16).next_multiple_of(PAGINA))?;
        let bufers = mesa.dma.coherente(entradas as usize * tam)?;
        let registro = mesa.dma.coherente(64)?;
        let cq = Cq::crear(mesa, log, eq)?;
        m.escribir::<u32>(0, 0x8000_0000u32.to_be());
        for i in 0..entradas as usize {
            let en = 64 + i * 16;
            m.escribir::<u32>(en, (tam as u32).to_be());
            m.escribir::<u32>(en + 4, llave.to_be());
            m.escribir::<u64>(en + 8, bufers.bus_en(i * tam).to_be());
        }
        let mtt = mesa.mtt(&m)?;
        let mut c = Contexto::nuevo(mesa.equipo, puerto, qpn, cq.numero, llave_de_timbre);
        c.pila_de_recepcion(entradas, 16);
        c.registro(registro.bus());
        c.levantar(mesa.o, qpn, mtt)?;
        let r = Recepciones { _m: m, bufers, registro, cq, qpn, entradas, tam, puestos: entradas, errores: 0 };
        r.publicar();
        Ok(r)
    }

    fn publicar(&self) {
        publicar();
        self.registro.escribir::<u32>(0, (self.puestos & 0xffff).to_be());
    }

    /// Recoge hasta `maximo` tramas. Con `reponer_etiqueta`, la VLAN que quitó
    /// el chip vuelve a los datos.
    pub fn recoger(&mut self, cola: u16, maximo: usize, reponer_etiqueta: bool, tramas: &mut Vec<Trama>) {
        let mut hechas = 0;
        while tramas.len() < maximo {
            let Some(base) = self.cq.mirar() else { break };
            let i = (self.cq.ci & (self.entradas - 1)) as usize;
            let cqe = &self.cq.m;
            let fallida = byte(cqe, base + 31) & 0x1f == CQE_ERROR;
            // Bit 4: CRC mal.
            let mala = fallida || byte(cqe, base + 19) & 1 << 4 != 0;
            let largo = be32(cqe, base + 20) as usize;
            let cabeza = be32(cqe, base);
            let tci = be16(cqe, base + 12);
            let estado = be16(cqe, base + 16);
            let suma = be16(cqe, base + 26);
            self.cq.avanzar();
            hechas += 1;
            if mala || largo < 14 || largo > self.tam {
                self.errores = self.errores.saturating_add(1);
                continue;
            }
            let mut datos = alloc::vec![0u8; largo];
            self.bufers.copiar_de(i * self.tam, &mut datos);
            let mut vlan = (cabeza & 1 << 29 != 0).then_some(tci);
            if reponer_etiqueta && let Some(t) = vlan.take() {
                let [a, b] = t.to_be_bytes();
                datos.splice(12..12, [0x81, 0x00, a, b]);
            }
            // IPOK y la suma en 0xffff: comprobada.
            let bien = estado & 1 << 12 != 0 && suma == 0xffff;
            tramas.push(Trama { datos, suma: if bien { Suma::Bien } else { Suma::SinComprobar }, vlan, cola });
        }
        if hechas > 0 {
            self.cq.guardar_ci();
            self.puestos = self.puestos.wrapping_add(hechas);
            self.publicar();
        }
    }
}

/// El contexto de una QP de Ethernet, tal como va en `RST2INIT` y siguientes.
pub struct Contexto {
    d: [u8; 248],
}

impl Contexto {
    /// `llave_de_timbre`: el contador donde suma (el sumidero si no hay).
    pub fn nuevo(equipo: &Equipo, puerto: u8, qpn: u32, cq: u32, contador: u8) -> Contexto {
        let mut c = Contexto { d: [0; 248] };
        let d = &mut c.d;
        // Camino sin migración.
        p32(d, 0, 7 << 16);
        p32(d, 4, equipo.pd);
        p8(d, 8, 0xff);
        // Sin pila de envío propia: un bloque de 64 bytes.
        p8(d, 10, 2);
        p32(d, 12, equipo.uar);
        p32(d, 16, qpn);
        // El camino principal empieza en 24.
        p8(d, 24 + 4, contador);
        p8(d, 24 + 8, 1);
        p8(d, 24 + 32, 0x83 | (puerto.saturating_sub(1) & 1) << 6);
        p32(d, 124, cq);
        p32(d, 156, cq);
        c
    }

    /// `bloques` de `paso` bytes (potencias de dos).
    fn pila_de_envio(&mut self, bloques: u32, paso: u32) {
        p8(&mut self.d, 10, (bloques.trailing_zeros() << 3 | (paso.trailing_zeros() - 4)) as u8);
    }

    fn pila_de_recepcion(&mut self, entradas: u32, paso: u32) {
        p8(&mut self.d, 9, (entradas.trailing_zeros() << 3 | (paso.trailing_zeros() - 4)) as u8);
    }

    fn registro(&mut self, bus: u64) {
        p64(&mut self.d, 160, bus);
    }

    /// La QP que solo reparte: `colas` (potencia de dos) seguidas desde `base`.
    pub fn reparto(&mut self, base: u32, colas: u32, udp: bool, toeplitz: bool, clave: &[u8; 40]) {
        p32(&mut self.d, 0, 7 << 16 | 1 << 13);
        let d = &mut self.d;
        // El contexto de reparto va 0x24 bytes dentro del camino principal.
        p32(d, 60, colas.trailing_zeros() << 24 | base);
        p32(d, 64, base);
        // 1: Toeplitz; 0: XOR.
        p8(d, 70, u8::from(toeplitz));
        // IPv6 (8), TCP sobre IPv6 (4), IPv4 (32), TCP sobre IPv4 (16); UDP 1 y 2.
        p8(d, 71, 8 | 4 | 32 | 16 | if udp { 1 | 2 } else { 0 });
        if let Some(t) = d.get_mut(72..112) {
            t.copy_from_slice(clave);
        }
        if udp {
            p32(d, 112, base);
        }
    }

    fn modificar(&mut self, o: &mut Ordenes, codigo: u16, qpn: u32, estado: u32) -> Result<(), Fallo> {
        let banderas = crate::hcr::b32(&self.d, 0) & !(0xf << 28) | estado << 28;
        p32(&mut self.d, 0, banderas);
        // Cuatro bytes de parámetros opcionales, cuatro libres y el contexto.
        let mut buzon = [0u8; 8 + 248];
        buzon[8..].copy_from_slice(&self.d);
        o.con_entrada(codigo, 0, qpn, &buzon)
    }

    /// De RST a RTS, pasando por INIT y RTR.
    pub fn levantar(&mut self, o: &mut Ordenes, qpn: u32, mtt: u64) -> Result<(), Fallo> {
        p8(&mut self.d, 203, (mtt >> 32) as u8);
        p32(&mut self.d, 204, mtt as u32);
        self.modificar(o, op::RST2INIT_QP, qpn, 1)?;
        self.modificar(o, op::INIT2RTR_QP, qpn, 2)?;
        self.modificar(o, op::RTR2RTS_QP, qpn, 3)
    }
}
