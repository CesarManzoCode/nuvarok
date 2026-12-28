//! El envío: una cola por categoría de acceso y otra para lo de grupo que sale
//! tras la baliza. Cada cola tiene a lo sumo una tanda de tramas encadenadas en
//! el chip.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use atheros_hal::trama;
use biblioteca::tiempo::Instante;
use controlador::Fallo;
use controlador::familias::wifi::{Cifrado, Enviada, Envio, ErrorTx, Intento, TASAS_LEGADAS, Tasa};
use controlador::pci::{Coherente, Dma, publicar, recoger};

use crate::chip::{Chip, Gen};
use crate::desc::{self, EstadoTx, PedidoTx, Proteccion, TipoTrama};
use crate::pcu::{self, CODIGOS, PREAMBULO_CORTO};
use crate::qcu::{COLA_GRUPO, COLAS_DATOS};

const BUFFERS: usize = 128;
const PAGINA: usize = 4096;
/// La trama va tras el descriptor.
const DATOS: usize = 64;
const MAXIMA: usize = PAGINA - DATOS;
const EN_COLA: usize = 256;
const DE_UNA_VEZ: usize = 8;
const ATASCO_MS: u64 = 1_000;

const COLAS: usize = COLAS_DATOS + 1;
const GRUPO: usize = COLAS_DATOS;
/// Con una sola cola de datos (AR5210) todo va por la de mejor esfuerzo.
const UNICA: usize = 1;
const REINTENTO: u8 = 0x08;

struct Pendiente {
    datos: Vec<u8>,
    largo_cabecera: u8,
    /// Con FCS y lo que añade el cifrado, sin el relleno.
    largo_aire: u16,
    estacion: Option<u16>,
    marca: u32,
    llave: Option<u8>,
    intentos: [Intento; 4],
    sin_acuse: bool,
    tipo: TipoTrama,
}

#[derive(Default)]
struct Cola {
    pendientes: VecDeque<Pendiente>,
    volando: VecDeque<(usize, Pendiente)>,
    desde: Option<Instante>,
    llena: bool,
}

#[derive(Default)]
pub struct Cuentas {
    pub tramas: u64,
    pub bytes: u64,
    pub errores: u64,
    pub reintentos: u64,
}

/// Lo que salió de una pasada por las colas.
#[derive(Default)]
pub struct Resultado {
    pub enviadas: Vec<Enviada>,
    pub hay_lugar: u8,
}

/// El índice en `TASAS_LEGADAS` de una tasa pedida y si es de preámbulo corto.
fn indice_de(t: Tasa) -> Option<(usize, bool)> {
    match t {
        Tasa::Legado { x100k, preambulo_corto } => {
            let i = TASAS_LEGADAS.iter().position(|&v| v == x100k)?;
            Some((i, preambulo_corto))
        }
        _ => None,
    }
}

/// El código del chip; el preámbulo corto solo existe en 2, 5.5 y 11 Mbit/s.
fn codigo_de(i: usize, corto: bool) -> u8 {
    let c = CODIGOS.get(i).copied().unwrap_or(CODIGOS[0]);
    if corto && (1..4).contains(&i) { c | PREAMBULO_CORTO } else { c }
}

/// La velocidad obligatoria con que se contesta a una de datos.
fn de_control(i: usize) -> usize {
    match i {
        0 => 0,
        1..=3 => 1,
        4 | 5 => 4,
        6 | 7 => 6,
        _ => 8,
    }
}

pub struct Envios {
    buffers: Vec<Coherente>,
    libres: Vec<usize>,
    colas: [Cola; COLAS],
    pub cuentas: Cuentas,
}

impl Envios {
    pub fn nuevo(dma: &Dma) -> Result<Envios, Fallo> {
        let mut buffers = Vec::with_capacity(BUFFERS);
        for _ in 0..BUFFERS {
            buffers.push(dma.coherente(PAGINA)?);
        }
        Ok(Envios { buffers, libres: (0..BUFFERS).collect(), colas: Default::default(), cuentas: Cuentas::default() })
    }

    /// Lo que el chip tenía vuelve al principio de su cola.
    pub fn recoger_tandas(&mut self) {
        for c in &mut self.colas {
            while let Some((b, mut p)) = c.volando.pop_back() {
                self.libres.push(b);
                if let Some(o) = p.datos.get_mut(1) {
                    *o |= REINTENTO;
                }
                c.pendientes.push_front(p);
            }
            c.desde = None;
        }
    }

    /// Descarta todo lo encolado; contesta cuántas tramas eran.
    pub fn tirar(&mut self) -> usize {
        self.recoger_tandas();
        let n = self.colas.iter().map(|c| c.pendientes.len()).sum();
        for c in &mut self.colas {
            c.pendientes.clear();
        }
        n
    }

    /// Descarta lo que espera para una estación que se quita.
    pub fn tirar_de(&mut self, estacion: u16) {
        for c in &mut self.colas {
            c.pendientes.retain(|p| p.estacion != Some(estacion));
        }
    }

    pub fn quieto(&self) -> bool {
        self.colas.iter().all(|c| c.pendientes.is_empty() && c.volando.is_empty())
    }

    /// Si hay tramas de grupo esperando la baliza DTIM.
    pub fn hay_de_grupo(&self) -> bool {
        !self.colas[GRUPO].pendientes.is_empty()
    }

    /// Encola una trama. `llave` es la entrada de la caché y su cifrado.
    pub fn transmitir(&mut self, ver: Gen, envio: &Envio<'_>, llave: Option<(u8, Cifrado)>) -> Result<(), ErrorTx> {
        let d = envio.datos;
        let Some(cabecera) = trama::largo_cabecera(d) else { return Err(ErrorTx::Medida) };
        let anadido = match llave.map(|k| k.1) {
            None => 0,
            Some(Cifrado::Wep40 | Cifrado::Wep104 | Cifrado::Tkip) => 4,
            Some(_) => 8,
        };
        let mut datos = Vec::with_capacity(d.len() + 2);
        trama::acolchar(d, &mut datos);
        if datos.len() > MAXIMA {
            return Err(ErrorTx::Medida);
        }
        let q = match ver {
            Gen::Ar5210 => UNICA,
            _ if envio.tras_dtim => GRUPO,
            _ => (envio.acceso as usize).min(COLAS_DATOS - 1),
        };
        let c = &mut self.colas[q];
        if c.pendientes.len() >= EN_COLA {
            c.llena = true;
            return Err(ErrorTx::ColaLlena);
        }
        let mut intentos = [Intento::default(); 4];
        for (i, t) in intentos.iter_mut().zip(envio.tasas.iter()) {
            *i = *t;
        }
        let grupo = d.get(4).is_some_and(|b| b & 1 != 0);
        let tipo = match (trama::tipo(d), trama::subtipo(d)) {
            (trama::TIPO_CONTROL, 10) => TipoTrama::PsPoll,
            (trama::TIPO_GESTION, 5) => TipoTrama::RespuestaSonda,
            (trama::TIPO_GESTION, 8) => TipoTrama::Baliza,
            _ => TipoTrama::Normal,
        };
        c.pendientes.push_back(Pendiente {
            largo_cabecera: cabecera.min(63) as u8,
            largo_aire: (d.len() + anadido + 4) as u16,
            datos,
            estacion: envio.estacion,
            marca: envio.marca,
            llave: llave.map(|k| k.0),
            intentos,
            sin_acuse: envio.sin_acuse || grupo,
            tipo,
        });
        Ok(())
    }

    /// El descriptor de una trama; además pone el campo de duración, que el
    /// chip no calcula.
    fn descriptor(chip: &Chip, es_5g: bool, p: &mut Pendiente) -> [u32; 6] {
        let lenta = if es_5g || chip.ver == Gen::Ar5210 { 4 } else { 0 };
        let mut tasas = [(0u8, 0u8); 4];
        let mut n = 0;
        let (mut primera, mut corto, mut rts, mut cts) = (lenta, false, false, false);
        for i in p.intentos.iter().filter(|i| i.veces > 0) {
            let Some((indice, breve)) = indice_de(i.tasa) else { continue };
            if n == 0 {
                (primera, corto, rts, cts) = (indice, breve, i.rts, i.cts);
            }
            tasas[n] = (codigo_de(indice, breve), i.veces.min(15));
            n += 1;
        }
        // Sin tasas (gestión, tramas sueltas): la más baja de la banda.
        if n == 0 {
            tasas[0] = (codigo_de(lenta, false), 10);
        }
        let control = de_control(primera);
        let acuse = pcu::duracion(control, 14, corto);
        // La duración no se toca en PS-Poll: ahí va el AID.
        if p.tipo != TipoTrama::PsPoll {
            let v = if p.sin_acuse { 0 } else { acuse.min(0x7fff) as u16 };
            if let Some(campo) = p.datos.get_mut(2..4) {
                campo.copy_from_slice(&v.to_le_bytes());
            }
        }
        let datos = pcu::duracion(primera, u32::from(p.largo_aire), corto);
        let codigo = codigo_de(control, corto);
        let proteccion = if rts {
            let duracion = acuse.saturating_add(datos).saturating_add(acuse).min(0x7fff) as u16;
            Proteccion::Rts { codigo, duracion }
        } else if cts {
            Proteccion::Cts { codigo, duracion: datos.saturating_add(acuse).min(0x7fff) as u16 }
        } else {
            Proteccion::Ninguna
        };
        desc::preparar_tx(
            chip.ver,
            &PedidoTx {
                largo_aire: u32::from(p.largo_aire),
                largo_buffer: p.datos.len() as u32,
                largo_cabecera: u32::from(p.largo_cabecera),
                tipo: p.tipo,
                tasas,
                llave: p.llave,
                antena: chip.banda_base.antena_tx,
                sin_acuse: p.sin_acuse,
                proteccion,
            },
        )
    }

    /// Da al chip la próxima tanda de una cola que esté libre.
    fn lanzar_cola(&mut self, chip: &mut Chip, es_5g: bool, q: usize) -> Result<(), Fallo> {
        if !self.colas[q].volando.is_empty() {
            return Ok(());
        }
        let n = self.colas[q].pendientes.len().min(DE_UNA_VEZ).min(self.libres.len());
        if n == 0 {
            return Ok(());
        }
        let buffers: Vec<usize> = self.libres.split_off(self.libres.len() - n);
        for (i, &b) in buffers.iter().enumerate() {
            let Some(mut p) = self.colas[q].pendientes.pop_front() else {
                self.libres.extend_from_slice(&buffers[i..]);
                break;
            };
            let Some(memoria) = self.buffers.get(b) else { continue };
            let control = Self::descriptor(chip, es_5g, &mut p);
            let siguiente = buffers.get(i + 1).and_then(|&s| self.buffers.get(s)).map_or(0, |s| s.bus() as u32);
            memoria.copiar_a(DATOS, &p.datos);
            memoria.escribir::<u32>(0, siguiente);
            memoria.escribir::<u32>(4, memoria.bus() as u32 + DATOS as u32);
            for (k, w) in control.iter().enumerate() {
                memoria.escribir::<u32>(8 + 4 * k, *w);
            }
            self.colas[q].volando.push_back((b, p));
        }
        publicar();
        let primero = self.colas[q].volando.front().and_then(|(b, _)| self.buffers.get(*b)).map(|m| m.bus() as u32);
        let Some(primero) = primero else { return Ok(()) };
        self.colas[q].desde = Some(Instante::ahora());
        let fisica = if q == GRUPO { COLA_GRUPO } else { q };
        if let Err(f) = chip.arrancar_cola(fisica, primero) {
            // Se vuelve a intentar en la próxima pasada.
            while let Some((b, p)) = self.colas[q].volando.pop_back() {
                self.libres.push(b);
                self.colas[q].pendientes.push_front(p);
            }
            self.colas[q].desde = None;
            return Err(f);
        }
        Ok(())
    }

    /// Arranca las colas de datos que tengan algo.
    pub fn lanzar(&mut self, chip: &mut Chip, es_5g: bool) -> Result<(), Fallo> {
        let mut fin = Ok(());
        for q in 0..COLAS_DATOS {
            fin = fin.and(self.lanzar_cola(chip, es_5g, q));
        }
        fin
    }

    /// Arranca lo de grupo; se llama al preparar una baliza DTIM.
    pub fn lanzar_grupo(&mut self, chip: &mut Chip, es_5g: bool) -> Result<(), Fallo> {
        self.lanzar_cola(chip, es_5g, GRUPO)
    }

    fn resolver(&mut self, q: usize, p: Pendiente, e: EstadoTx, r: &mut Resultado) {
        let usadas: Vec<&Intento> = p.intentos.iter().filter(|i| i.veces > 0 && indice_de(i.tasa).is_some()).collect();
        let serie = usize::from(e.serie).min(usadas.len().saturating_sub(1));
        let antes: u32 = usadas.iter().take(serie).map(|i| u32::from(i.veces)).sum();
        let intentos = (antes + u32::from(e.largos) + 1).min(255) as u8;
        self.cuentas.reintentos = self.cuentas.reintentos.wrapping_add(u64::from(intentos - 1));
        if e.ok {
            self.cuentas.tramas = self.cuentas.tramas.wrapping_add(1);
            self.cuentas.bytes = self.cuentas.bytes.wrapping_add(u64::from(p.largo_aire));
        } else {
            self.cuentas.errores = self.cuentas.errores.wrapping_add(1);
        }
        if p.marca != 0 || p.estacion.is_some() {
            r.enviadas.push(Enviada {
                marca: p.marca,
                estacion: p.estacion,
                acusada: e.ok && !p.sin_acuse,
                dormia: e.filtrada,
                tasa: usadas.get(serie).map(|i| i.tasa),
                intentos,
                tramas: 0,
                acusadas: 0,
            });
        }
        let c = &mut self.colas[q];
        if c.llena && c.pendientes.len() < EN_COLA / 2 {
            c.llena = false;
            r.hay_lugar |= 1 << q.min(COLAS_DATOS - 1);
        }
    }

    /// Recoge lo que el chip haya terminado. Contesta si alguna trama se quedó
    /// sin datos a medio salir.
    pub fn atender(&mut self, chip: &Chip, r: &mut Resultado) -> bool {
        let mut corta = false;
        for q in 0..COLAS {
            while let Some(&(b, _)) = self.colas[q].volando.front() {
                let Some(memoria) = self.buffers.get(b) else { break };
                let estado = if chip.ver == Gen::Ar5212 { 7 } else { 5 };
                if memoria.leer32(estado * 4) & 1 == 0 {
                    break;
                }
                recoger();
                let mut d = [0u32; desc::PALABRAS];
                for (k, w) in d.iter_mut().enumerate() {
                    *w = memoria.leer32(4 * k);
                }
                let Some(e) = desc::estado_tx(chip.ver, &d) else { break };
                let Some((b, p)) = self.colas[q].volando.pop_front() else { break };
                self.libres.push(b);
                corta |= e.corta_de_datos;
                self.colas[q].desde = (!self.colas[q].volando.is_empty()).then(Instante::ahora);
                self.resolver(q, p, e, r);
            }
        }
        corta
    }

    /// Si alguna cola lleva demasiado sin contestar.
    pub fn atascado(&self) -> Option<String> {
        self.colas.iter().enumerate().find_map(|(q, c)| {
            // Lo de grupo espera a su baliza.
            if q == GRUPO {
                return None;
            }
            let ms = c.desde?.transcurrido().como_ms();
            (ms > ATASCO_MS).then(|| format!("la cola {} no contesta hace {} ms", q, ms))
        })
    }
}
