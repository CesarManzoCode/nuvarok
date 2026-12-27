//! El controlador: arranque del transporte (simple o rápido, con el camino
//! directo), colas, errores, sucesos y bloqueo.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use biblioteca::tiempo::monotonico;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Causa, Con, Fallo};
use hba::mapa::{nivel, orden_al_disco};
use hba::util::lectura_escritura;
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::Resultado;

use crate::cfg::*;
use crate::topologia::{self, Clase, Destino, DiscoDirecto, tipo_de};

/// Órdenes de datos a la vez.
const MAXIMO_RANURAS: u32 = 128;
const BYTES_PROPIO: usize = 32 * 1024;
/// Cada cuánto tiene que avanzar el latido sin interrupciones.
const LATIDO_NS: i64 = 30_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transporte {
    Simple,
    Rapido,
    Acel1,
    Acel2,
}

#[derive(Clone, Copy, Default)]
struct Ranura {
    dentro: bool,
    /// Salió por el camino directo hacia este disco.
    directa: Option<u32>,
    destino: u64,
    /// Tramos y dirección de la orden CISS ya armada.
    tramos: usize,
}

struct Terminada {
    ranura: u16,
    /// La palabra que devolvió el firmware se refiere a una ranura válida.
    fin: Final,
}

pub struct Hpsa {
    aparato: Aparato,
    reg: Registros,
    conf: Registros,
    conf_base: usize,
    vectores: Vectores,
    dma: Dma,
    ordenes: Coherente,
    directas: Coherente,
    respuestas: Coherente,
    propio: Coherente,
    transporte: Transporte,
    posicion: usize,
    ciclo: u64,
    cola: usize,
    /// Cuántos bloques de 16 bytes lee el chip según los tramos.
    bloques: [u32; 33],
    bloques_directos: [u32; 33],
    tramos_directos: usize,
    tramos_maximos: usize,
    datos: u16,
    ranuras: Vec<Ranura>,
    sueltas: Vec<Terminada>,
    destinos: BTreeMap<u64, Destino>,
    discos: BTreeMap<u32, (DiscoDirecto, u32)>,
    avisa_sucesos: bool,
    cambiaron: bool,
    latido: u32,
    latido_en: i64,
    actividad_en: i64,
    ausente: bool,
    apagado: bool,
    desvios: u64,
    directas_hechas: u64,
}

fn cubetas(cubetas: &[u32], tramos: usize, minimo: u32) -> [u32; 33] {
    let mut t = [0u32; 33];
    for (n, lugar) in t.iter_mut().enumerate().take(tramos.min(32) + 1) {
        let tamano = n as u32 + minimo;
        *lugar = cubetas.iter().position(|&c| c >= tamano).unwrap_or(cubetas.len()) as u32;
    }
    t
}

impl Hpsa {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: &mut Diario) -> Result<Hpsa, Fallo> {
        let (_, reg) = Registros::primero(&aparato, reg::LARGO)?;
        let valor = reg.leer32(reg::BAR_TABLA) & 0xffff;
        if !(0x10..=0x24).contains(&valor) || valor % 4 != 0 {
            return Err(Fallo::protocolo(format!("la tabla de configuración dice estar en el registro {:#x}", valor)));
        }
        let lugar = reg.leer32(reg::LUGAR_TABLA) as usize;
        let conf = Registros::bar(&aparato, (valor - 0x10) / 4, lugar.saturating_add(tabla::LARGO))?;
        let dma = Dma::nuevo(&aparato, 64)?;
        // Las órdenes y la cola de respuestas van por debajo de 4 GiB.
        let baja = Dma::nuevo(&aparato, 32)?;
        let total = MAXIMO_RANURAS as usize + 1;
        let ordenes = baja.coherente(total * orden::BYTES_RANURA)?;
        let directas = baja.coherente(total * orden::BYTES_RANURA)?;
        let respuestas = baja.coherente(1024 * 8)?;
        let propio = dma.coherente(BYTES_PROPIO)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        let mut h = Hpsa {
            aparato,
            reg,
            conf,
            conf_base: lugar,
            vectores,
            dma,
            ordenes,
            directas,
            respuestas,
            propio,
            transporte: Transporte::Simple,
            posicion: 0,
            ciclo: 1,
            cola: 0,
            bloques: [0; 33],
            bloques_directos: [0; 33],
            tramos_directos: 0,
            tramos_maximos: orden::MAXIMO_TRAMOS,
            datos: 0,
            ranuras: Vec::new(),
            sueltas: Vec::new(),
            destinos: BTreeMap::new(),
            discos: BTreeMap::new(),
            avisa_sucesos: false,
            cambiaron: false,
            latido: 0,
            latido_en: 0,
            actividad_en: 0,
            ausente: false,
            apagado: false,
            desvios: 0,
            directas_hechas: 0,
        };
        h.arrancar(diario)?;
        Ok(h)
    }

    fn conf32(&self, d: usize) -> u32 {
        self.conf.leer32(self.conf_base + d)
    }

    fn fijar_conf32(&self, d: usize, v: u32) {
        self.conf.escribir32(self.conf_base + d, v);
    }

    fn pedir_cambio(&self, que: &str) -> Result<(), Fallo> {
        self.reg.escribir32(reg::TIMBRE, PEDIR_CAMBIO);
        espera::exigir(que, 20_000_000, || self.reg.leer32(reg::TIMBRE) & PEDIR_CAMBIO == 0)
    }

    /// Deja el transporte configurado; vale al arrancar y después de reiniciar.
    fn arrancar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        espera::bits("esperar que el firmware esté listo", 120_000_000, u32::MAX, FIRMWARE_LISTO, || self.reg.leer32(reg::BLOC))?;
        self.reg.escribir32(reg::MASCARA_INTERRUPCION, SIN_INTERRUPCION_SIMPLE);
        let firma = self.conf32(tabla::FIRMA);
        if firma.to_le_bytes() != *b"CISS" {
            return Err(Fallo::protocolo(format!("la tabla de configuración tiene la firma {:#010x} y no «CISS»", firma)));
        }
        let soporte = self.conf32(tabla::TRANSPORTES);
        self.ranuras.clear();
        self.sueltas.clear();
        if soporte & metodo::RAPIDO != 0 {
            self.arrancar_rapido(soporte)?;
        } else if soporte & metodo::SIMPLE != 0 {
            let maximo = self.conf32(tabla::ORDENES_SIMPLE);
            self.transporte = Transporte::Simple;
            self.datos = maximo.saturating_sub(2).clamp(2, MAXIMO_RANURAS) as u16;
            self.fijar_conf32(tabla::PEDIR_TRANSPORTE, metodo::SIMPLE);
            self.fijar_conf32(tabla::ALTA_ORDENES, 0);
            self.pedir_cambio("pasar al modo simple")?;
            if self.conf32(tabla::TRANSPORTE_ACTIVO) & metodo::SIMPLE == 0 {
                return Err(Fallo::protocolo("el firmware no entró en el modo simple"));
            }
        } else {
            return Err(Fallo::no_soportado(&format!("un firmware que solo ofrece los transportes {:#x}", soporte)));
        }
        self.ranuras.resize(usize::from(self.datos) + 1, Ranura::default());
        self.avisa_sucesos = self.conf32(tabla::SOPORTE_VARIOS) & AVISA_SUCESOS != 0;
        self.latido = self.conf32(tabla::LATIDO);
        self.latido_en = monotonico();
        self.actividad_en = self.latido_en;
        self.apagado = false;
        self.reg.escribir32(reg::MASCARA_INTERRUPCION, 0);
        self.reg.asentar(reg::MASCARA_INTERRUPCION);
        diario.anotar(format!(
            "firmware listo; transporte {}, {} órdenes, interrupciones {}",
            self.nombre_transporte(),
            self.datos,
            self.vectores.nombre()
        ));
        // Que los informes de LUN no salgan de una caché vieja.
        if let Err(f) = self.sin_cache_de_informe() {
            diario.anotar(format!("no se pudo apagar la caché de informes: {}", f));
        }
        Ok(())
    }

    fn arrancar_rapido(&mut self, soporte: u32) -> Result<(), Fallo> {
        let maximo = self.conf32(tabla::ORDENES_RAPIDO).clamp(16, 1024);
        self.cola = maximo as usize;
        self.posicion = 0;
        self.ciclo = 1;
        self.datos = (maximo - 2).min(MAXIMO_RANURAS) as u16;
        self.transporte = if soporte & metodo::ACEL1 != 0 {
            Transporte::Acel1
        } else if soporte & metodo::ACEL2 != 0 {
            Transporte::Acel2
        } else {
            Transporte::Rapido
        };
        let trans = self.conf32(tabla::METODOS) as usize;
        let base = self.conf_base.checked_add(trans).filter(|&b| b + trans::LARGO <= self.conf.largo() && b % 4 == 0);
        let Some(base) = base else { return Err(Fallo::protocolo(format!("la tabla de transporte está en {:#x}", trans))) };
        let mut cuantos = [5u32, 6, 8, 10, 12, 20, 28, 36];
        for (i, &c) in cuantos.iter().enumerate() {
            self.conf.escribir32(base + trans::BLOQUES + 4 * i, c);
        }
        self.bloques = cubetas(&cuantos, 32, 4);
        self.respuestas.poner_cero(0, self.cola * 8);
        self.conf.escribir32(base + trans::TAMANO_COLA, maximo);
        self.conf.escribir32(base + trans::COLAS, 1);
        self.conf.escribir32(base + trans::CONTADOR_BAJO, 0);
        self.conf.escribir32(base + trans::CONTADOR_ALTO, 0);
        self.conf.escribir32(base + trans::COLA0_ALTO, 0);
        self.conf.escribir32(base + trans::COLA0_BAJO, self.respuestas.bus() as u32);
        if matches!(self.transporte, Transporte::Acel1 | Transporte::Acel2) {
            let tope = if self.transporte == Transporte::Acel1 { acel1::MAXIMO_TRAMOS } else { acel2::MAXIMO_TRAMOS };
            self.tramos_directos = (self.conf32(tabla::ACEL_TRAMOS) as usize).min(tope);
        }
        self.fijar_conf32(tabla::ALTA_ORDENES, 0);
        let transporte = metodo::RAPIDO | metodo::MSIX_DIRIGIDO | soporte & (metodo::ETIQUETAS_CORTAS | metodo::ACEL1 | metodo::ACEL2);
        self.fijar_conf32(tabla::PEDIR_TRANSPORTE, transporte);
        if self.transporte == Transporte::Acel1 {
            self.fijar_conf32(tabla::ESPERA_AGRUPAR, 10);
            self.fijar_conf32(tabla::CUENTA_AGRUPAR, 4);
        }
        self.pedir_cambio("pasar al modo rápido")?;
        if self.conf32(tabla::TRANSPORTE_ACTIVO) & metodo::RAPIDO == 0 {
            return Err(Fallo::protocolo("el firmware no entró en el modo rápido"));
        }
        match self.transporte {
            Transporte::Acel1 => {
                self.reg.escribir32(reg::ACEL1_COLA, 0);
                self.posicion = self.reg.leer32(reg::ACEL1_PRODUCTOR) as usize % self.cola;
                cuantos[7] = self.tramos_directos as u32 + 8;
                self.bloques_directos = cubetas(&cuantos, self.tramos_directos, 8);
                for i in 0..self.cola {
                    self.respuestas.escribir::<u64>(i * 8, u64::MAX);
                }
                self.pedir_cambio("habilitar el camino directo 1")?;
            }
            Transporte::Acel2 => {
                let mut c = [5u32, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 0];
                c[15] = self.tramos_directos as u32 + 4;
                self.bloques_directos = cubetas(&c, self.tramos_directos, 4);
                let donde = self.conf_base + self.conf32(tabla::ACEL_TABLA) as usize;
                if donde % 4 != 0 || donde + 64 > self.conf.largo() {
                    return Err(Fallo::protocolo(format!("la tabla del camino directo está en {:#x}", donde)));
                }
                for (i, &v) in c.iter().enumerate() {
                    self.conf.escribir32(donde + 4 * i, v);
                }
                self.pedir_cambio("habilitar el camino directo 2")?;
            }
            _ => {}
        }
        Ok(())
    }

    fn nombre_transporte(&self) -> &'static str {
        match self.transporte {
            Transporte::Simple => "simple",
            Transporte::Rapido => "rápido",
            Transporte::Acel1 => "rápido con camino directo 1",
            Transporte::Acel2 => "rápido con camino directo 2",
        }
    }

    // --- Lo que ve la topología ----------------------------------------------------------

    pub fn hay_camino_directo(&self) -> bool {
        matches!(self.transporte, Transporte::Acel1 | Transporte::Acel2)
    }

    pub fn tramos_maximos(&self) -> u32 {
        self.tramos_maximos as u32
    }

    pub fn ranuras_de_datos(&self) -> u16 {
        self.datos.saturating_sub(1)
    }

    pub fn poner_destinos(&mut self, destinos: Vec<Destino>, discos: Vec<DiscoDirecto>) {
        self.destinos = destinos.into_iter().map(|d| (d.clave, d)).collect();
        let antes = core::mem::take(&mut self.discos);
        self.discos = discos.into_iter().map(|d| (d.asa, (d, antes.get(&d.asa).map_or(0, |x| x.1)))).collect();
    }

    // --- Envío -----------------------------------------------------------------------------

    /// Arma la orden CISS en la ranura `n`.
    fn armar(&self, n: usize, lun: &[u8; 8], cdb: &[u8], tramos: &[controlador::pci::Tramo], sentido: Sentido, mensaje: bool) {
        let b = n * orden::BYTES_RANURA;
        let o = &self.ordenes;
        o.poner_cero(b, orden::BYTES_RANURA);
        o.escribir::<u8>(b + orden::TRAMOS_EN_ORDEN, tramos.len() as u8);
        o.escribir::<u16>(b + orden::TRAMOS_TOTALES, tramos.len() as u16);
        o.copiar_a(b + orden::ETIQUETA, &((n as u64) << 4).to_le_bytes());
        o.copiar_a(b + orden::LUN, lun);
        o.escribir::<u8>(b + orden::LARGO_CDB, cdb.len().min(16) as u8);
        o.escribir::<u8>(b + orden::TIPO, tipo_de(sentido, mensaje));
        o.copiar_a(b + orden::CDB, &cdb[..cdb.len().min(16)]);
        o.copiar_a(b + orden::ERROR_DIRECCION, &o.bus_en(b + orden::ERROR_EN_RANURA).to_le_bytes());
        o.escribir::<u32>(b + orden::ERROR_LARGO, orden::LARGO_ERROR as u32);
        for (i, t) in tramos.iter().enumerate().take(orden::MAXIMO_TRAMOS) {
            let s = b + orden::TRAMOS + 16 * i;
            let ultimo = if i + 1 == tramos.len() { orden::ULTIMO_TRAMO } else { 0 };
            o.copiar_a(s, &t.bus.to_le_bytes());
            o.copiar_a(s + 8, &(t.largo as u32).to_le_bytes());
            o.copiar_a(s + 12, &ultimo.to_le_bytes());
        }
    }

    fn publicar_ciss(&self, n: usize, tramos: usize) {
        let e = n * orden::BYTES_RANURA + orden::ERROR_EN_RANURA;
        self.ordenes.poner_cero(e, orden::LARGO_ERROR);
        let mut direccion = self.ordenes.bus_en(n * orden::BYTES_RANURA) as u32;
        if self.transporte != Transporte::Simple {
            direccion |= 1 | self.bloques[tramos.min(32)] << 1;
        }
        dma::publicar();
        self.reg.escribir32(reg::COLA_PEDIDOS, direccion);
    }

    /// Intenta sacar una lectura o escritura por el camino directo. Devuelve el
    /// disco elegido.
    fn por_directo(&mut self, p: &Pedido<'_>) -> Option<u32> {
        if !self.hay_camino_directo() || p.tramos.is_empty() || p.tramos.len() > self.tramos_directos {
            return None;
        }
        let (escribe, lba, bloques) = lectura_escritura(p.cdb)?;
        if bloques == 0 {
            return None;
        }
        let d = self.destinos.get_mut(&p.destino)?;
        let mut cifrado = None;
        let (asa, orden_cdb, largo_cdb) = match &d.clase {
            Clase::Fisico { directo } => {
                let asa = (*directo)?;
                if matches!(p.cdb.len(), 10 | 16) {
                    let mut c = [0u8; 16];
                    c[..p.cdb.len()].copy_from_slice(p.cdb);
                    (asa, c, p.cdb.len())
                } else {
                    let (c, l) = orden_al_disco(escribe, lba, bloques);
                    (asa, c, l)
                }
            }
            Clase::Volumen { nivel: raid, mapa } => {
                let m = mapa.as_ref()?;
                // Escribir por aquí dejaría sin actualizar espejos y paridad.
                if escribe && *raid != nivel::R0 {
                    return None;
                }
                if m.cifrado && self.transporte != Transporte::Acel2 {
                    return None;
                }
                let lugar = m.geometria.ubicar(*raid, lba, bloques, d.turno)?;
                d.turno = d.turno.wrapping_add(1);
                let asa = *m.discos.get(lugar.entrada)?;
                if m.cifrado {
                    cifrado = Some((m.clave, lba.saturating_mul(u64::from(m.bytes_bloque)) / 512));
                }
                let (mut c, l) = orden_al_disco(escribe, lugar.bloque, lugar.bloques);
                if matches!(p.cdb.len(), 10 | 16) {
                    c[1] = p.cdb[1];
                }
                (asa, c, l)
            }
        };
        let lun = d.lun;
        let (disco, dentro) = self.discos.get_mut(&asa)?;
        if *dentro >= disco.profundidad {
            return None;
        }
        *dentro += 1;
        let n = usize::from(p.ranura);
        let b = n * orden::BYTES_RANURA;
        let a = &self.directas;
        a.poner_cero(b, orden::BYTES_RANURA);
        if self.transporte == Transporte::Acel1 {
            let control = if p.direccion == Sentido::AlAparato { acel1::HACIA_EL_DISCO } else { acel1::DESDE_EL_DISCO };
            let error = self.ordenes.bus_en(b + orden::ERROR_EN_RANURA) as u32;
            self.ordenes.poner_cero(b + orden::ERROR_EN_RANURA, orden::LARGO_ERROR);
            a.escribir::<u16>(b + acel1::DESTINO, asa as u16);
            a.escribir::<u32>(b + acel1::ERROR, error);
            a.escribir::<u8>(b + acel1::LARGO_ERROR, orden::LARGO_ERROR as u8);
            a.escribir::<u8>(b + acel1::LUGAR_TRAMOS, 32);
            a.escribir::<u32>(b + acel1::LARGO_DATOS, p.largo);
            a.escribir::<u16>(b + acel1::BANDERAS, acel1::PEDIDO_DE_DATOS | largo_cdb as u16);
            a.escribir::<u32>(b + acel1::CONTROL, control);
            a.copiar_a(b + acel1::CDB, &orden_cdb);
            a.escribir::<u16>(b + acel1::CONTEXTO, acel1::FORMATO_CISS);
            a.escribir::<u64>(b + acel1::ETIQUETA, (n as u64) << 4);
            a.escribir::<u64>(b + acel1::DIRECCION, a.bus_en(b));
            a.copiar_a(b + acel1::LUN, &lun);
            for (i, t) in p.tramos.iter().enumerate() {
                let s = b + acel1::TRAMOS + 16 * i;
                let ultimo = if i + 1 == p.tramos.len() { orden::ULTIMO_TRAMO } else { 0 };
                a.copiar_a(s, &t.bus.to_le_bytes());
                a.copiar_a(s + 8, &(t.largo as u32).to_le_bytes());
                a.copiar_a(s + 12, &ultimo.to_le_bytes());
            }
            dma::publicar();
            let direccion = a.bus_en(b) as u32 | 1 | self.bloques_directos[p.tramos.len().min(32)] << 1 | acel1::TIPO_EN_DIRECCION;
            self.reg.escribir32(reg::COLA_PEDIDOS, direccion);
        } else {
            let mut hacia = if p.direccion == Sentido::AlAparato { acel2::HACIA_EL_DISCO } else { acel2::HACIA_EL_HOST };
            if let Some((clave, primero)) = cifrado {
                hacia |= acel2::CIFRADA;
                a.escribir::<u16>(b + acel2::CLAVE, clave);
                a.escribir::<u32>(b + acel2::AJUSTE_BAJO, primero as u32);
                a.escribir::<u32>(b + acel2::AJUSTE_ALTO, (primero >> 32) as u32);
            }
            a.escribir::<u8>(b + acel2::TIPO, acel2::TIPO_ORDEN);
            a.escribir::<u8>(b + acel2::DIRECCION, hacia);
            a.escribir::<u32>(b + acel2::NEXO, asa);
            a.escribir::<u32>(b + acel2::ETIQUETA, (n as u32) << 4);
            a.copiar_a(b + acel2::CDB, &orden_cdb);
            a.escribir::<u32>(b + acel2::LARGO_DATOS, p.largo);
            a.escribir::<u8>(b + acel2::CUANTOS_TRAMOS, p.tramos.len() as u8);
            a.escribir::<u64>(b + acel2::ERROR_DIRECCION, a.bus_en(b + acel2::RESPUESTA));
            a.escribir::<u32>(b + acel2::ERROR_LARGO, acel2::LARGO_RESPUESTA as u32);
            for (i, t) in p.tramos.iter().enumerate() {
                let s = b + acel2::TRAMOS + 16 * i;
                let ultimo = if i + 1 == p.tramos.len() { acel2::ULTIMO_TRAMO } else { 0 };
                a.copiar_a(s, &t.bus.to_le_bytes());
                a.copiar_a(s + 8, &(t.largo as u32).to_le_bytes());
                a.escribir::<u8>(s + 15, ultimo);
            }
            dma::publicar();
            let direccion = a.bus_en(b) as u32 | self.bloques_directos[p.tramos.len().min(32)];
            self.reg.escribir32(reg::COLA_PEDIDOS, direccion);
        }
        Some(asa)
    }

    // --- Recogida --------------------------------------------------------------------------

    /// La próxima palabra de respuesta del firmware.
    fn respuesta(&mut self) -> Option<u32> {
        match self.transporte {
            Transporte::Simple => {
                let v = self.reg.leer32(reg::COLA_RESPUESTAS);
                (v != FIFO_VACIA).then_some(v)
            }
            Transporte::Rapido | Transporte::Acel2 => {
                let v = self.respuestas.leer64(self.posicion * 8);
                if v & 1 != self.ciclo {
                    return None;
                }
                self.posicion += 1;
                if self.posicion >= self.cola {
                    self.posicion = 0;
                    self.ciclo ^= 1;
                }
                Some(v as u32)
            }
            Transporte::Acel1 => {
                let v = self.respuestas.leer64(self.posicion * 8);
                if v == u64::MAX {
                    return None;
                }
                self.respuestas.escribir::<u64>(self.posicion * 8, u64::MAX);
                self.posicion = (self.posicion + 1) % self.cola.max(1);
                dma::publicar();
                self.reg.escribir32(reg::ACEL1_CONSUMIDOR, self.posicion as u32);
                Some(v as u32)
            }
        }
    }

    /// Lee el error de una orden CISS terminada.
    fn resultado(&self, n: usize) -> Final {
        let e = n * orden::BYTES_RANURA + orden::ERROR_EN_RANURA;
        let mut b = [0u8; orden::LARGO_ERROR];
        self.ordenes.copiar_de(e, &mut b);
        let estado = u16::from_le_bytes([b[error::ESTADO], b[error::ESTADO + 1]]);
        let resto = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        let largo = usize::from(b[error::LARGO_SENTIDO]).min(error::MAXIMO_SENTIDO);
        let sentido = b[error::SENTIDO..error::SENTIDO + largo].to_vec();
        let scsi = b[error::ESTADO_SCSI];
        let fallo = |c: ClaseFallo, que: &str| Final::Fallo(FalloOrden::nuevo(c, format!("el controlador: {} (estado {:#x})", que, estado)));
        match estado {
            error::BIEN => Final::Scsi(Resultado::default()),
            error::ESTADO_DEL_APARATO if scsi == 0 && sentido.is_empty() => fallo(ClaseFallo::Ausente, "la unidad no contestó"),
            error::ESTADO_DEL_APARATO => Final::Scsi(Resultado { estado: scsi, sentido, resto }),
            error::DATOS_DE_MENOS => Final::Scsi(Resultado { estado: scsi, sentido, resto }),
            error::DATOS_DE_MAS => fallo(ClaseFallo::Aparato, "la unidad mandó datos de más"),
            error::INVALIDA => fallo(ClaseFallo::Ausente, "orden inválida o unidad que ya no está"),
            error::PROTOCOLO => fallo(ClaseFallo::Enlace, "error de protocolo"),
            error::HARDWARE => fallo(ClaseFallo::Aparato, "error de hardware"),
            error::CONEXION_PERDIDA => fallo(ClaseFallo::Enlace, "se perdió la conexión"),
            error::ABORTADA => fallo(ClaseFallo::Cancelada, "orden abortada"),
            error::ABORTADA_SIN_PEDIRLO => Final::Repetir,
            error::PLAZO => fallo(ClaseFallo::Plazo, "venció en el controlador"),
            error::ACELERADOR_APAGADO => Final::Repetir,
            _ => fallo(ClaseFallo::Aparato, "no pudo con la orden"),
        }
    }

    /// Vacía la cola de respuestas.
    fn cosechar(&mut self) {
        // Nunca más vueltas que ranuras hay.
        for _ in 0..self.cola.max(1024) {
            let Some(v) = self.respuesta() else { break };
            dma::recoger();
            let n = (v >> 4) as usize;
            let Some(r) = self.ranuras.get_mut(n) else { continue };
            if !r.dentro {
                continue;
            }
            self.actividad_en = monotonico();
            if let Some(asa) = r.directa.take() {
                let (destino, tramos) = (r.destino, r.tramos);
                if let Some(d) = self.discos.get_mut(&asa) {
                    d.1 = d.1.saturating_sub(1);
                }
                let b = n * orden::BYTES_RANURA;
                let (fallo, apagar) = if self.transporte == Transporte::Acel2 {
                    let servicio = self.directas.leer32(b + acel2::RESPUESTA + acel2::SERVICIO).to_le_bytes();
                    (servicio[0] != 0 || servicio[1] != 0, servicio[0] == acel2::SERVICIO_FALLO && servicio[1] == acel2::ACELERADOR_APAGADO)
                } else {
                    let e = (self.ordenes.leer32(b + orden::ERROR_EN_RANURA) >> 16) as u16;
                    (e != error::BIEN, e == error::ACELERADOR_APAGADO)
                };
                if fallo {
                    // Por el camino del firmware, que da el error completo.
                    if apagar && let Some(d) = self.destinos.get_mut(&destino) {
                        match &mut d.clase {
                            Clase::Fisico { directo } => *directo = None,
                            Clase::Volumen { mapa, .. } => *mapa = None,
                        }
                        self.cambiaron = true;
                    }
                    self.desvios = self.desvios.saturating_add(1);
                    self.publicar_ciss(n, tramos);
                    continue;
                }
                self.directas_hechas = self.directas_hechas.saturating_add(1);
                r_libre(&mut self.ranuras, n);
                self.sueltas.push(Terminada { ranura: n as u16, fin: Final::Scsi(Resultado::default()) });
                continue;
            }
            r.dentro = false;
            let fin = self.resultado(n);
            self.sueltas.push(Terminada { ranura: n as u16, fin });
        }
    }

    // --- Órdenes propias ---------------------------------------------------------------------

    fn propia(&mut self, lun: &[u8; 8], cdb: &[u8], largo: usize, sentido: Sentido, mensaje: bool) -> Result<(), Fallo> {
        let n = usize::from(self.datos);
        if largo > BYTES_PROPIO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bytes en una orden propia", largo)));
        }
        if self.ranuras.get(n).is_none_or(|r| r.dentro) {
            return Err(Fallo::nuevo(Causa::Lleno, "la orden propia anterior sigue dentro"));
        }
        let tramos = [controlador::pci::Tramo { bus: self.propio.bus(), largo }];
        let tramos: &[controlador::pci::Tramo] = if largo == 0 { &[] } else { &tramos };
        for _ in 0..4 {
            self.armar(n, lun, cdb, tramos, sentido, mensaje);
            self.ranuras[n] = Ranura { dentro: true, tramos: tramos.len(), ..Ranura::default() };
            self.publicar_ciss(n, tramos.len());
            let mut fin = None;
            espera::hasta(30_000_000, || {
                self.cosechar();
                if let Some(i) = self.sueltas.iter().position(|t| usize::from(t.ranura) == n) {
                    fin = Some(self.sueltas.remove(i).fin);
                }
                fin.is_some()
            });
            let que = cdb.first().copied().unwrap_or(0);
            match fin {
                None => return Err(Fallo::plazo(&format!("la orden propia {:02x}", que))),
                Some(Final::Scsi(r)) if r.estado == scsi::estado::BIEN => return Ok(()),
                Some(Final::Scsi(r)) if scsi::Sentido::leer(&r.sentido).is_some_and(|s| s.clave == scsi::sentido::clave::ATENCION) => {}
                Some(Final::Scsi(r)) => {
                    let texto = scsi::unidad::fallo_de("orden propia", &r);
                    return Err(Fallo::protocolo(format!("{:02x}: {}", que, texto)));
                }
                Some(Final::Fallo(f)) => return Err(Fallo::protocolo(format!("{:02x}: {}", que, f))),
                Some(Final::Repetir) => {}
            }
        }
        Err(Fallo::protocolo("la orden propia no salió tras cuatro intentos"))
    }

    /// Una orden propia que lee en `destino`.
    pub fn leer(&mut self, lun: &[u8; 8], cdb: &[u8], destino: &mut [u8]) -> Result<(), Fallo> {
        let largo = destino.len();
        if largo > BYTES_PROPIO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} bytes en una orden propia", largo)));
        }
        self.propio.poner_cero(0, largo);
        self.propia(lun, cdb, largo, Sentido::DelAparato, false)?;
        self.propio.copiar_de(0, destino);
        Ok(())
    }

    fn escribir(&mut self, cdb: &[u8], datos: &[u8]) -> Result<(), Fallo> {
        self.propio.copiar_a(0, datos);
        self.propia(&[0; 8], cdb, datos.len(), Sentido::AlAparato, false)
    }

    fn sin_cache_de_informe(&mut self) -> Result<(), Fallo> {
        let mut opciones = [0u8; 4];
        let mut cdb = [0u8; 16];
        cdb[0] = BMIC_LEER;
        cdb[6] = BMIC_PEDIR_DIAGNOSTICO;
        self.leer(&[0; 8], &cdb, &mut opciones)?;
        let nuevas = (u32::from_le_bytes(opciones) | SIN_CACHE_DE_INFORME).to_le_bytes();
        cdb[0] = BMIC_ESCRIBIR;
        cdb[6] = BMIC_FIJAR_DIAGNOSTICO;
        self.escribir(&cdb, &nuevas)
    }
}

fn r_libre(ranuras: &mut [Ranura], n: usize) {
    if let Some(r) = ranuras.get_mut(n) {
        r.dentro = false;
    }
}

impl Adaptador for Hpsa {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        self.vectores.modo()
    }

    fn ranuras(&self) -> u16 {
        self.datos.max(2)
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        let n = usize::from(p.ranura);
        if n >= usize::from(self.datos) || self.ranuras.get(n).is_none_or(|r| r.dentro) {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, format!("la ranura {} no está libre", n)));
        }
        if p.cdb.len() > 16 {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes en este controlador"));
        }
        if p.tramos.len() > self.tramos_maximos {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} tramos en una orden", p.tramos.len())));
        }
        let Some(lun) = self.destinos.get(&p.destino).map(|d| d.lun) else {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "el controlador ya no la presenta"));
        };
        self.armar(n, &lun, p.cdb, p.tramos, p.direccion, false);
        self.ranuras[n] = Ranura { dentro: true, directa: None, destino: p.destino, tramos: p.tramos.len() };
        match self.por_directo(p) {
            Some(asa) => self.ranuras[n].directa = Some(asa),
            None => self.publicar_ciss(n, p.tramos.len()),
        }
        Ok(())
    }

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        self.cosechar();
        hechos.extend(self.sueltas.drain(..).map(|t| Hecho { ranura: t.ranura, fin: t.fin }));
    }

    fn atender(&mut self, numero: u32) {
        if self.vectores.es_linea() && self.transporte != Transporte::Simple {
            let _ = self.reg.leer32(reg::ESTADO_SALIDA);
            self.reg.escribir32(reg::LIMPIAR_SALIDA, SALIDA_PENDIENTE);
            let _ = self.reg.leer32(reg::ESTADO_SALIDA);
        }
        if self.vectores.es_linea() && self.transporte == Transporte::Simple {
            // La línea baja al vaciar la cola.
            self.cosechar();
        }
        let _ = self.vectores.confirmar(numero);
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.reg.leer32(reg::BLOC) == u32::MAX && self.reg.leer32(reg::ESTADO_INTERRUPCION) == u32::MAX {
            self.ausente = true;
            return Ok(());
        }
        if self.avisa_sucesos {
            let sucesos = self.conf32(tabla::SUCESOS);
            if sucesos != 0 {
                if sucesos & SUCESOS_QUE_CAMBIAN != 0 {
                    self.cambiaron = true;
                }
                self.fijar_conf32(tabla::LIMPIAR, sucesos);
                self.reg.escribir32(reg::TIMBRE, LIMPIAR_SUCESOS);
                espera::hasta(2_000_000, || self.reg.leer32(reg::TIMBRE) & LIMPIAR_SUCESOS == 0);
            }
        }
        let ahora = monotonico();
        if ahora.saturating_sub(self.latido_en) >= LATIDO_NS && ahora.saturating_sub(self.actividad_en) >= LATIDO_NS {
            let latido = self.conf32(tabla::LATIDO);
            if latido == self.latido {
                return Err(Fallo::protocolo(format!(
                    "el firmware está colgado: el latido sigue en {:#x} (BLOC {:#010x})",
                    latido,
                    self.reg.leer32(reg::BLOC)
                )));
            }
            self.latido = latido;
            self.latido_en = ahora;
        }
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambiaron)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        topologia::listar(self)
    }

    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo> {
        let d = self.destinos.get(&destino).ok_or_else(|| Fallo::ausente("la unidad"))?;
        let lun = d.lun;
        let alcance = match d.clase {
            Clase::Fisico { .. } => REINICIAR_DESTINO,
            Clase::Volumen { .. } => REINICIAR_LUN,
        };
        let mut cdb = [0u8; 16];
        cdb[0] = MENSAJE_REINICIO;
        cdb[1] = alcance;
        self.propia(&lun, &cdb, 0, Sentido::Ninguno, true)
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.reg.escribir32(reg::MASCARA_INTERRUPCION, SIN_INTERRUPCION_SIMPLE);
        // El núcleo guarda y repone la configuración PCI alrededor.
        self.aparato.reiniciar().con("reiniciar el controlador")?;
        espera::pausa_ms(3000);
        self.aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        for d in self.discos.values_mut() {
            d.1 = 0;
        }
        let mut diario = Diario::nuevo("hpsa");
        self.arrancar(&mut diario)
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        let mut cdb = [0u8; 12];
        cdb[0] = BMIC_ESCRIBIR;
        cdb[6] = BMIC_VACIAR_CACHE;
        cdb[8] = 4;
        self.escribir(&cdb, &[0; 4])
    }

    fn suspender(&mut self) {
        self.apagar();
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        let mut diario = Diario::nuevo("hpsa");
        self.arrancar(&mut diario)?;
        Ok(true)
    }

    fn apagar(&mut self) {
        if self.apagado || self.ausente {
            return;
        }
        self.apagado = true;
        self.reg.escribir32(reg::MASCARA_INTERRUPCION, SIN_INTERRUPCION_SIMPLE);
        self.reg.asentar(reg::MASCARA_INTERRUPCION);
        let _ = self.aparato.bus_maestro(false);
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!(
            "HPE Smart Array (CISS): transporte {}, {} órdenes, interrupciones {}; {} unidades presentadas, {} discos con camino directo; {} órdenes directas y {} desviadas",
            self.nombre_transporte(),
            self.datos,
            self.vectores.nombre(),
            self.destinos.len(),
            self.discos.len(),
            self.directas_hechas,
            self.desvios
        )
    }
}
