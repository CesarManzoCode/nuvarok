//! El disco: negociación, la cola de pedidos, errores y energía.
//!
//! virtio no tiene forma de abortar un pedido: el que se vence se saca
//! reiniciando el aparato, que deja de tocar la memoria, y los demás que estaban
//! en curso se mandan otra vez.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use comun_virtio::{Cola, Trozo, config32, config64, f, negociar};
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Datos, FalloOrden, InfoUnidad, Limites, Lugar,
    Novedades, Orden, Que, Rango, Reanudacion, Respuesta, Salud, Terminada, TipoUnidad, Transporte, estado as en, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma};
use controlador::{Avisos, Causa, Con, Fallo, espera};

const AVISO_COLA: u32 = 0;
const AVISO_CONFIG: u32 = 1;

const SIZE_MAX: u64 = 1 << 1;
const SEG_MAX: u64 = 1 << 2;
const RO: u64 = 1 << 5;
const BLK_SIZE: u64 = 1 << 6;
const FLUSH: u64 = 1 << 9;
const TOPOLOGY: u64 = 1 << 10;
const CONFIG_WCE: u64 = 1 << 11;
const DISCARD: u64 = 1 << 13;
const WRITE_ZEROES: u64 = 1 << 14;
const LIFETIME: u64 = 1 << 15;
const DESEADAS: u64 =
    SIZE_MAX | SEG_MAX | RO | BLK_SIZE | FLUSH | TOPOLOGY | CONFIG_WCE | DISCARD | WRITE_ZEROES | LIFETIME;

/// Tipos de pedido.
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;
const T_GET_LIFETIME: u32 = 10;
const T_DISCARD: u32 = 11;
const T_WRITE_ZEROES: u32 = 13;

const S_OK: u8 = 0;
const S_IOERR: u8 = 1;
const S_UNSUPP: u8 = 2;

/// Sectores de 512 bytes: la unidad de todo el protocolo.
const SECTOR: u64 = 512;
/// Bytes por pedido en la memoria propia: cabecera, estado y los datos de las
/// órdenes sin datos del servicio (rangos, identificación, desgaste).
const POR_PEDIDO: usize = 512;
const CABECERA: usize = 0;
const ESTADO: usize = 16;
const PROPIOS: usize = 32;
const MAX_RANGOS: u32 = ((POR_PEDIDO - PROPIOS) / 16) as u32;
/// Entradas de la cola que se piden.
const ENTRADAS: u16 = 256;
/// Tramos por pedido como mucho: con ellos la cadena aún va en tabla indirecta.
const MAX_TRAMOS: u32 = 18;
const PLAZO_MS: u64 = 30_000;
const PLAZO_LARGO_MS: u64 = 120_000;
const UNIDAD: u32 = 1;

fn ahora_ms() -> u64 {
    u64::try_from(monotonico()).unwrap_or(0) / 1_000_000
}

struct Pedido {
    orden: Orden,
    vence: u64,
    /// Ya se repitió tras un reinicio.
    repetido: bool,
}

pub struct Disco {
    aparato: Box<dyn AparatoVirtio>,
    avisos: Avisos,
    dma: Dma,
    cola: Cola,
    memoria: Coherente,
    pedidos: Vec<Option<Pedido>>,
    /// Los que esperan entrar otra vez tras un reinicio.
    esperan: VecDeque<(Orden, bool)>,
    acordadas: u64,
    info: InfoUnidad,
    serie: String,
    terminadas: Vec<Terminada>,
    cambios: Vec<CambioUnidad>,
    contadores: Contadores,
    registro: VecDeque<String>,
    diario: Diario,
    reinicios: u64,
    anunciada: bool,
    suspendido: bool,
    perdido: bool,
}

/// Lo que dice la configuración del aparato sobre el disco.
fn describir_unidad(a: &dyn AparatoVirtio, acordadas: u64, serie: &str) -> Result<InfoUnidad, Fallo> {
    let capacidad = config64(a, 0)?;
    let tamano = if acordadas & BLK_SIZE != 0 { config32(a, 20)? } else { 512 };
    if !(512..=65536).contains(&tamano) || !tamano.is_power_of_two() {
        return Err(Fallo::protocolo(format!("el disco virtio dice sectores de {} bytes", tamano)));
    }
    let por_sector = u64::from(tamano) / SECTOR;
    let mut info = InfoUnidad {
        tipo: TipoUnidad::Disco,
        transporte: Transporte::Virtual,
        lugar: Lugar::default(),
        fabricante: String::from("virtio"),
        modelo: String::from("Disco virtio"),
        serie: String::from(serie),
        sectores: capacidad / por_sector,
        tamano_sector: tamano,
        tamano_fisico: tamano,
        cola: 1,
        ..InfoUnidad::default()
    };
    if acordadas & TOPOLOGY != 0 {
        let mut t = [0u8; 8];
        a.leer_config(24, &mut t)?;
        info.tamano_fisico = tamano.checked_shl(u32::from(t[0].min(16))).unwrap_or(tamano);
        info.alineacion = u32::from(t[1]);
        info.optimo = u32::from_le_bytes([t[4], t[5], t[6], t[7]]);
    }
    if acordadas & RO != 0 {
        info.estado |= en::SOLO_LECTURA;
    }
    if acordadas & FLUSH != 0 {
        info.sabe |= sabe::VACIAR;
        // Sin la opción, quien ofrece vaciar tiene caché de escritura.
        let en_caliente = if acordadas & CONFIG_WCE != 0 { comun_virtio::config8(a, 32)? != 0 } else { true };
        if en_caliente {
            info.estado |= en::CACHE_ESCRITURA;
        }
    }
    if acordadas & LIFETIME != 0 {
        info.sabe |= sabe::SALUD;
    }
    let en_logicos = |sectores: u32| u32::try_from(u64::from(sectores) / por_sector).unwrap_or(u32::MAX);
    if acordadas & DISCARD != 0 {
        let (maximo, rangos, alineacion) = (config32(a, 36)?, config32(a, 40)?, config32(a, 44)?);
        if maximo != 0 && rangos != 0 {
            info.sabe |= sabe::DESCARTAR;
            info.descarte.rangos = rangos.min(MAX_RANGOS);
            info.descarte.sectores = en_logicos(maximo).max(1);
            info.descarte.granularidad = en_logicos(alineacion);
        }
    }
    if acordadas & WRITE_ZEROES != 0 {
        let maximo = config32(a, 48)?;
        if maximo != 0 {
            info.sabe |= sabe::CEROS;
            info.descarte.ceros = en_logicos(maximo).max(1);
        }
    }
    let tramos = if acordadas & SEG_MAX != 0 { config32(a, 12)?.clamp(1, MAX_TRAMOS) } else { 1 };
    let bytes_tramo = if acordadas & SIZE_MAX != 0 { config32(a, 8)?.clamp(512, 1 << 22) } else { 1 << 22 };
    let total = (u64::from(tramos) * u64::from(bytes_tramo)).min(4 << 20);
    info.limites = Limites {
        sectores: u32::try_from(total / u64::from(tamano)).unwrap_or(1).max(1),
        tramos,
        bytes_tramo,
        alineacion: tamano,
        frontera: 0,
        sin_huecos: 0,
        profundidad: 1,
    };
    Ok(info)
}

/// Reinicia, acuerda y arma la cola.
fn poner_en_marcha(a: &dyn AparatoVirtio, dma: &Dma, avisos: &Avisos) -> Result<(u64, Cola), Fallo> {
    let acordadas = negociar(a, DESEADAS, 0)?;
    let cola = Cola::crear(a, dma, 0, acordadas, ENTRADAS)?;
    cola.activar(a, avisos, AVISO_COLA)?;
    a.listo()?;
    Ok((acordadas, cola))
}

impl Disco {
    pub fn abrir(aparato: Box<dyn AparatoVirtio>, avisos: Avisos, mut diario: Diario) -> Result<Disco, Fallo> {
        let dma = aparato.dma().con("el dominio DMA del disco virtio")?;
        let (acordadas, cola) = poner_en_marcha(aparato.as_ref(), &dma, &avisos)?;
        aparato.avisar_config(&avisos, AVISO_CONFIG)?;
        let n = usize::from(cola.tamano());
        let memoria = dma.coherente(n * POR_PEDIDO)?;
        let info = describir_unidad(aparato.as_ref(), acordadas, "")?;
        diario.anotar(format!(
            "virtio-blk: {} sectores de {} bytes, cola de {}, características {:#x}",
            info.sectores,
            info.tamano_sector,
            cola.tamano(),
            acordadas
        ));
        let mut pedidos = Vec::new();
        pedidos.resize_with(n, || None);
        let mut disco = Disco {
            aparato,
            avisos,
            dma,
            cola,
            memoria,
            pedidos,
            esperan: VecDeque::new(),
            acordadas,
            info,
            serie: String::new(),
            terminadas: Vec::new(),
            cambios: Vec::new(),
            contadores: Contadores::default(),
            registro: VecDeque::new(),
            diario,
            reinicios: 0,
            anunciada: false,
            suspendido: false,
            perdido: false,
        };
        match disco.identificar() {
            Ok(serie) => {
                disco.serie = serie.clone();
                disco.info.serie = serie;
            }
            Err(f) => disco.diario.anotar(format!("virtio-blk: sin identificador: {}", f)),
        }
        Ok(disco)
    }

    /// Pide la cadena de identificación (hasta 20 bytes) y la espera.
    fn identificar(&mut self) -> Result<String, Fallo> {
        let base = 0;
        self.cabecera(base, T_GET_ID, 0);
        self.memoria.poner_cero(base + PROPIOS, 20);
        let trozos = [
            self.trozo(base + CABECERA, 16, false),
            self.trozo(base + PROPIOS, 20, true),
            self.trozo(base + ESTADO, 1, true),
        ];
        self.cola.poner(&trozos, 0)?;
        self.cola.avisar_si_hace_falta(self.aparato.as_ref());
        espera::exigir("la identificación del disco virtio", 2_000_000, || self.cola.hay_usados())?;
        self.cola.usado();
        let _ = self.cola.pedir_avisos();
        let estado = self.estado_de(0);
        if estado != S_OK {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("estado {}", estado)));
        }
        let mut b = [0u8; 20];
        self.memoria.copiar_de(base + PROPIOS, &mut b);
        let fin = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        Ok(String::from_utf8_lossy(&b[..fin]).into_owned())
    }

    fn trozo(&self, d: usize, largo: u32, escribe: bool) -> Trozo {
        Trozo { bus: self.memoria.bus() + d as u64, largo, escribe }
    }

    fn cabecera(&self, base: usize, tipo: u32, sector: u64) {
        let mut c = [0u8; 16];
        c[0..4].copy_from_slice(&tipo.to_le_bytes());
        c[8..16].copy_from_slice(&sector.to_le_bytes());
        self.memoria.copiar_a(base + CABECERA, &c);
        self.memoria.copiar_a(base + ESTADO, &[0xff]);
    }

    fn estado_de(&self, ficha: usize) -> u8 {
        let mut e = [0u8; 1];
        self.memoria.copiar_de(ficha * POR_PEDIDO + ESTADO, &mut e);
        e[0]
    }

    fn sectores_por_logico(&self) -> u64 {
        u64::from(self.info.tamano_sector) / SECTOR
    }

    /// El sector de 512 bytes de `lba`, si `sectores` caben en el disco.
    fn sector(&self, lba: u64, sectores: u64) -> Result<u64, FalloOrden> {
        if lba.checked_add(sectores).is_none_or(|f| f > self.info.sectores) {
            return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, "la orden pasa del final del disco"));
        }
        Ok(lba * self.sectores_por_logico())
    }

    /// Escribe los rangos de un descarte o de ceros en la memoria del pedido.
    fn rangos(&self, base: usize, rangos: &[Rango], liberar: bool) -> Result<u32, FalloOrden> {
        if rangos.is_empty() || rangos.len() > MAX_RANGOS as usize {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} rangos en una orden", rangos.len())));
        }
        for (i, r) in rangos.iter().enumerate() {
            let sector = self.sector(r.lba, r.sectores)?;
            let cuantos = u32::try_from(r.sectores.saturating_mul(self.sectores_por_logico()))
                .map_err(|_| FalloOrden::nuevo(ClaseFallo::Argumento, "un rango demasiado largo"))?;
            let mut s = [0u8; 16];
            s[0..8].copy_from_slice(&sector.to_le_bytes());
            s[8..12].copy_from_slice(&cuantos.to_le_bytes());
            s[12..16].copy_from_slice(&u32::from(liberar).to_le_bytes());
            self.memoria.copiar_a(base + PROPIOS + i * 16, &s);
        }
        Ok((rangos.len() * 16) as u32)
    }

    /// La cadena de una orden en el pedido `ficha`; `Ok(None)`: no necesita
    /// mandar nada.
    fn armar(&self, ficha: usize, orden: &Orden) -> Result<Option<Vec<Trozo>>, FalloOrden> {
        let base = ficha * POR_PEDIDO;
        let protegido = self.info.estado & en::SOLO_LECTURA != 0;
        let escribe = matches!(orden.que, Que::Escribir { .. } | Que::Descartar(_) | Que::Ceros { .. });
        if escribe && protegido {
            return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "el disco es de solo lectura"));
        }
        let mut trozos = Vec::with_capacity(MAX_TRAMOS as usize + 2);
        trozos.push(self.trozo(base + CABECERA, 16, false));
        match &orden.que {
            Que::Leer { lba, sectores } | Que::Escribir { lba, sectores, .. } => {
                if matches!(orden.que, Que::Escribir { fua: true, .. }) {
                    return Err(FalloOrden::no_soportado("escribir al medio sin vaciar"));
                }
                let lee = matches!(orden.que, Que::Leer { .. });
                let sector = self.sector(*lba, u64::from(*sectores))?;
                let Datos::Dma(tramos) = &orden.datos else {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "los datos no están en memoria fijada"));
                };
                let largo = u64::from(*sectores) * u64::from(self.info.tamano_sector);
                if orden.datos.largo() as u64 != largo || tramos.len() > self.info.limites.tramos as usize {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "los datos no miden lo que la orden"));
                }
                self.cabecera(base, if lee { T_IN } else { T_OUT }, sector);
                for t in tramos {
                    let largo = u32::try_from(t.largo).ok().filter(|l| *l <= self.info.limites.bytes_tramo);
                    let largo = largo.ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Argumento, "un tramo demasiado largo"))?;
                    trozos.push(Trozo { bus: t.bus, largo, escribe: lee });
                }
            }
            Que::Vaciar => {
                // Sin caché de escritura no hay nada que vaciar.
                if self.acordadas & FLUSH == 0 {
                    return Ok(None);
                }
                self.cabecera(base, T_FLUSH, 0);
            }
            Que::Descartar(rangos) => {
                if !self.info.sabe(sabe::DESCARTAR) {
                    return Err(FalloOrden::no_soportado("descartar"));
                }
                let largo = self.rangos(base, rangos, false)?;
                self.cabecera(base, T_DISCARD, 0);
                trozos.push(self.trozo(base + PROPIOS, largo, false));
            }
            Que::Ceros { lba, sectores, liberar } => {
                if !self.info.sabe(sabe::CEROS) || *sectores > self.info.descarte.ceros {
                    return Err(FalloOrden::no_soportado("escribir ceros"));
                }
                let puede = *liberar && comun_virtio::config8(self.aparato.as_ref(), 56)? != 0;
                let largo = self.rangos(base, &[Rango { lba: *lba, sectores: u64::from(*sectores) }], puede)?;
                self.cabecera(base, T_WRITE_ZEROES, 0);
                trozos.push(self.trozo(base + PROPIOS, largo, false));
            }
            Que::Salud => {
                if self.acordadas & LIFETIME == 0 {
                    return Err(FalloOrden::no_soportado("leer la salud"));
                }
                self.cabecera(base, T_GET_LIFETIME, 0);
                self.memoria.poner_cero(base + PROPIOS, 6);
                trozos.push(self.trozo(base + PROPIOS, 6, true));
            }
            Que::Cruda(_) => return Err(FalloOrden::no_soportado("órdenes crudas en un disco virtio")),
            Que::Medio(_) => return Err(FalloOrden::no_soportado("expulsar o bloquear un disco virtio")),
        }
        trozos.push(self.trozo(base + ESTADO, 1, true));
        Ok(Some(trozos))
    }

    fn terminar(&mut self, orden: Orden, resultado: Result<Respuesta, FalloOrden>) {
        self.contadores.ordenes += 1;
        if let Err(f) = &resultado {
            self.contadores.errores += 1;
            self.anotar(format!("{}: {}", orden.que.nombre(), f));
        }
        self.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
    }

    fn anotar(&mut self, linea: String) {
        if self.registro.len() >= 16 {
            self.registro.pop_front();
        }
        self.registro.push_back(linea);
    }

    /// Manda una orden; `Err` si ahora no hay lugar.
    fn lanzar(&mut self, orden: Orden, repetido: bool) -> Result<(), Orden> {
        let Some(ficha) = self.pedidos.iter().position(Option::is_none) else { return Err(orden) };
        let trozos = match self.armar(ficha, &orden) {
            Ok(Some(t)) => t,
            Ok(None) => {
                self.terminar(orden, Ok(Respuesta::Nada));
                return Ok(());
            }
            Err(f) => {
                self.terminar(orden, Err(f));
                return Ok(());
            }
        };
        if let Err(f) = self.cola.poner(&trozos, ficha as u32) {
            if f.causa == Causa::Lleno {
                return Err(orden);
            }
            self.terminar(orden, Err(f.into()));
            return Ok(());
        }
        let plazo = match orden.plazo_ms {
            0 if matches!(orden.que, Que::Vaciar | Que::Descartar(_) | Que::Ceros { .. }) => PLAZO_LARGO_MS,
            0 => PLAZO_MS,
            p => u64::from(p),
        };
        self.pedidos[ficha] = Some(Pedido { orden, vence: ahora_ms() + plazo, repetido });
        Ok(())
    }

    fn resultado(&mut self, ficha: usize, orden: &Orden) -> Result<Respuesta, FalloOrden> {
        match self.estado_de(ficha) {
            S_OK => {}
            S_IOERR => {
                let clase = if matches!(orden.que, Que::Leer { .. }) { ClaseFallo::Medio } else { ClaseFallo::Aparato };
                return Err(FalloOrden::nuevo(clase, "el anfitrión contestó VIRTIO_BLK_S_IOERR"));
            }
            S_UNSUPP => return Err(FalloOrden::no_soportado(orden.que.nombre())),
            otro => return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("estado {:#x}", otro))),
        }
        Ok(match &orden.que {
            Que::Leer { sectores, .. } | Que::Escribir { sectores, .. } => {
                let bytes = u64::from(*sectores) * u64::from(self.info.tamano_sector);
                if matches!(orden.que, Que::Leer { .. }) {
                    self.contadores.sectores_leidos += u64::from(*sectores);
                } else {
                    self.contadores.sectores_escritos += u64::from(*sectores);
                }
                Respuesta::Movidos(bytes)
            }
            Que::Salud => {
                let mut b = [0u8; 6];
                self.memoria.copiar_de(ficha * POR_PEDIDO + PROPIOS, &mut b);
                let previo = u16::from_le_bytes([b[0], b[1]]);
                let desgaste = u16::from_le_bytes([b[2], b[3]]).max(u16::from_le_bytes([b[4], b[5]]));
                let mut s = Salud {
                    bien: (previo != 0).then_some(previo < 3),
                    desgaste: (1..=11).contains(&desgaste).then(|| (desgaste * 10) as u8),
                    ..Salud::default()
                };
                match previo {
                    2 => s.avisos.push(String::from("se gastó el 80 % de los bloques de repuesto")),
                    3 => s.avisos.push(String::from("se gastó el 90 % de los bloques de repuesto")),
                    _ => {}
                }
                Respuesta::Salud(Box::new(s))
            }
            _ => Respuesta::Nada,
        })
    }

    fn cosechar(&mut self) {
        while let Some(u) = self.cola.usado() {
            let ficha = u.ficha as usize;
            let Some(p) = self.pedidos.get_mut(ficha).and_then(Option::take) else { continue };
            controlador::pci::dma::recoger();
            let r = self.resultado(ficha, &p.orden);
            self.terminar(p.orden, r);
        }
        if self.cola.rota() {
            self.recuperar("la cola quedó rota");
        }
    }

    fn despachar(&mut self) {
        while let Some((orden, repetido)) = self.esperan.pop_front() {
            if let Err(orden) = self.lanzar(orden, repetido) {
                self.esperan.push_front((orden, repetido));
                break;
            }
        }
        self.cola.avisar_si_hace_falta(self.aparato.as_ref());
    }

    /// Reinicia el aparato y repite una vez lo que estaba dentro.
    fn recuperar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.contadores.recuperaciones += 1;
        self.diario.avisar(format!("virtio-blk: {}: se reinicia el aparato", motivo));
        let nueva = poner_en_marcha(self.aparato.as_ref(), &self.dma, &self.avisos);
        let dentro: Vec<Pedido> = self.pedidos.iter_mut().filter_map(Option::take).collect();
        match nueva {
            Ok((acordadas, cola)) => {
                self.acordadas = acordadas;
                self.cola = cola;
                for p in dentro {
                    if p.repetido {
                        self.terminar(p.orden, Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("{}, y ya se había repetido", motivo))));
                    } else {
                        self.contadores.reintentos += 1;
                        self.esperan.push_back((p.orden, true));
                    }
                }
                if self.reinicios > 8 {
                    self.caer("se reinició demasiadas veces");
                }
            }
            Err(f) => {
                // Sin confirmar el reinicio el aparato puede seguir usando la
                // memoria: no se devuelve nada como terminado.
                self.diario.avisar(format!("virtio-blk: no se pudo reiniciar: {}", f));
                for (i, p) in dentro.into_iter().enumerate() {
                    self.pedidos[i] = Some(p);
                }
                self.perdido = true;
            }
        }
    }

    fn caer(&mut self, motivo: &str) {
        self.info.estado |= en::CAIDA;
        self.cambios.push(CambioUnidad::Cambio { id: UNIDAD, info: Box::new(self.info.clone()) });
        while let Some((orden, _)) = self.esperan.pop_front() {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, motivo)));
        }
    }

    fn releer(&mut self) {
        match describir_unidad(self.aparato.as_ref(), self.acordadas, &self.serie) {
            Ok(info) => {
                if info.sectores != self.info.sectores || info.estado != self.info.estado {
                    self.info = info;
                    self.cambios.push(CambioUnidad::Cambio { id: UNIDAD, info: Box::new(self.info.clone()) });
                }
            }
            Err(f) => self.diario.avisar(format!("virtio-blk: al releer la configuración: {}", f)),
        }
    }
}

impl Comun for Disco {
    fn describir(&self) -> String {
        format!(
            "Disco virtio: {} sectores de {} bytes; cola de {} ({} en vuelo); características {:#x}; {} reinicios",
            self.info.sectores,
            self.info.tamano_sector,
            self.cola.tamano(),
            self.cola.en_vuelo(),
            self.acordadas,
            self.reinicios
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.perdido
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        let fin = ahora_ms() + 5_000;
        while self.cola.en_vuelo() != 0 && ahora_ms() < fin {
            self.cosechar();
            espera::pausa_us(100);
        }
        if self.cola.en_vuelo() != 0 {
            notas.push(format!("quedaban {} pedidos: se repetirán al volver", self.cola.en_vuelo()));
        }
        match self.aparato.reiniciar() {
            Ok(()) => {
                for p in self.pedidos.iter_mut().filter_map(Option::take) {
                    self.esperan.push_back((p.orden, p.repetido));
                }
            }
            Err(f) => notas.push(format!("no se pudo detener: {}", f)),
        }
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let (acordadas, cola) = poner_en_marcha(self.aparato.as_ref(), &self.dma, &self.avisos)?;
        self.aparato.avisar_config(&self.avisos, AVISO_CONFIG)?;
        (self.acordadas, self.cola, self.suspendido) = (acordadas, cola, false);
        self.releer();
        self.despachar();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorAlmacenamiento for Disco {
    fn dma(&self) -> Option<Dma> {
        Some(self.dma.clone())
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        if self.suspendido {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "el disco está suspendido")));
            return Ok(());
        }
        if self.info.estado & en::CAIDA != 0 || self.perdido {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el disco no responde")));
            return Ok(());
        }
        if orden.unidad != UNIDAD {
            self.terminar(orden, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "no hay esa unidad")));
            return Ok(());
        }
        if !self.esperan.is_empty() {
            return Err(orden);
        }
        self.lanzar(orden, false)
    }

    fn empujar(&mut self) {
        self.cola.avisar_si_hace_falta(self.aparato.as_ref());
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) {
        self.contadores.interrupciones += 1;
        if self.suspendido {
            return;
        }
        if numero == AVISO_CONFIG {
            if self.aparato.necesita_reinicio() {
                self.recuperar("el anfitrión pidió reiniciar");
            } else {
                self.releer();
            }
        }
        // Sin interrupción propia para cada cola, ambos avisos pueden traerla.
        if let Err(f) = self.aparato.confirmar(0) {
            self.diario.anotar(format!("virtio-blk: {}", f));
        }
        loop {
            self.cosechar();
            if !self.cola.pedir_avisos() {
                break;
            }
        }
        self.despachar();
    }

    fn revisar(&mut self) {
        if self.suspendido || self.perdido {
            return;
        }
        self.cosechar();
        let ahora = ahora_ms();
        if self.pedidos.iter().flatten().any(|p| p.vence <= ahora) {
            self.recuperar("un pedido no terminó a tiempo");
        } else if self.aparato.necesita_reinicio() {
            self.recuperar("el anfitrión pidió reiniciar");
        }
        self.despachar();
    }

    fn novedades(&mut self) -> Novedades {
        if !self.anunciada {
            self.anunciada = true;
            self.cambios.insert(0, CambioUnidad::Nueva { id: UNIDAD, info: Box::new(self.info.clone()) });
        }
        Novedades {
            terminadas: core::mem::take(&mut self.terminadas),
            cambios: core::mem::take(&mut self.cambios),
            ofrecidos: Vec::new(),
        }
    }

    fn contadores(&self, _id: u32) -> Contadores {
        self.contadores.clone()
    }

    fn registro(&self, _id: u32) -> Vec<String> {
        self.registro.iter().cloned().collect()
    }
}

impl Drop for Disco {
    fn drop(&mut self) {
        if let Err(f) = self.aparato.reiniciar() {
            // Puede seguir escribiendo en lo que tiene: no se devuelve.
            biblioteca::eprintln!("virtio-blk: no se pudo detener el aparato: {}", f);
            core::mem::forget(core::mem::take(&mut self.pedidos));
        }
    }
}
