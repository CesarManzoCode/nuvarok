//! Una unidad ATA o ATAPI: identificarla, cumplir sus órdenes y recuperarla.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use ata::mas::{self, Atapi, Detalle, caracteristica};
use ata::smart::{self, suborden};
use ata::Identificacion;
use controlador::familias::almacenamiento::{
    Ahorro, ClaseFallo, Contadores, Cruda, Datos, FalloOrden, IdUnidad, InfoUnidad, Limites,
    LimitesDescarte, ProtocoloAta, Que, RegistrosAta, Respuesta, RespuestaCruda, Salud, Sentido,
    TipoUnidad, estado, sabe,
};
use scsi::{Accion, Ejecutor, Rarezas, Resultado, Traslado, UnidadScsi, cdb};

use crate::{Chip, Clase, MAX_TRANSFERENCIA, Protocolo, Tarea};

const PLAZO_CORTO: u32 = 10_000;
const PLAZO_DATOS: u32 = 30_000;
const PLAZO_LARGO: u32 = 60_000;
const MAX_REGISTRO: usize = 16;
/// Errores de enlace seguidos antes de bajar de velocidad.
const ENLACE_MALO: u32 = 2;

pub struct Unidad {
    pub id: IdUnidad,
    pub puerto: usize,
    pub clase: Clase,
    pub info: InfoUnidad,
    /// El número de serie del IDENTIFY: para saber si sigue siendo la misma.
    pub serie: String,
    disco: Option<Identificacion>,
    detalle: Option<Detalle>,
    atapi: Option<Atapi>,
    scsi: Option<UnidadScsi>,
    pub contadores: Contadores,
    pub registro: Vec<String>,
    ahorro: Ahorro,
    errores_enlace: u32,
}

fn tarea(r: RegistrosAta, extendida: bool, protocolo: Protocolo, plazo_ms: u32) -> Tarea {
    Tarea { r, extendida, protocolo, plazo_ms }
}

fn simple(orden: u8, caracteristicas: u8, cuenta: u8) -> Tarea {
    let r = RegistrosAta { orden, caracteristicas: u16::from(caracteristicas), cuenta: u16::from(cuenta), ..RegistrosAta::default() };
    tarea(r, false, Protocolo::SinDatos, PLAZO_DATOS)
}

/// Los 512 bytes de IDENTIFY, con un par de intentos.
pub fn identificar(chip: &mut dyn Chip, puerto: usize, clase: Clase) -> Result<Vec<u8>, FalloOrden> {
    let orden = if clase == Clase::Atapi { mas::orden::IDENTIFICAR_PAQUETE } else { ata::orden::IDENTIFICAR };
    let t = tarea(RegistrosAta { orden, ..RegistrosAta::default() }, false, Protocolo::PioLeer, PLAZO_CORTO);
    let mut b = vec![0u8; 512];
    let mut intento = 0;
    loop {
        match chip.orden(puerto, &t, &mut b) {
            Ok(_) => return Ok(b),
            Err(e) if intento >= 2 => return Err(e.en("IDENTIFY")),
            Err(_) => {
                intento += 1;
                chip.detectar(puerto)?;
            }
        }
    }
}

/// El número de serie de un IDENTIFY (palabras 10 a 19), para saber si es el mismo.
pub fn serie_de(identify: &[u8]) -> String {
    if identify.len() < 512 {
        return String::new();
    }
    ata::identificar::texto_ata(identify, 10, 20)
}

impl Unidad {
    /// Identifica lo que hay en el puerto y arma su unidad.
    pub fn crear(chip: &mut dyn Chip, puerto: usize, clase: Clase, id: IdUnidad) -> Result<Unidad, FalloOrden> {
        let crudo = identificar(chip, puerto, clase)?;
        let notas = chip.preparar(puerto, &crudo, clase);
        let base = InfoUnidad {
            transporte: chip.transporte(puerto),
            lugar: chip.lugar(puerto),
            velocidad: chip.velocidad(puerto),
            identificacion: crudo.clone(),
            notas,
            sabe: if chip.enchufable(puerto) { sabe::ENCHUFABLE } else { 0 },
            ..InfoUnidad::default()
        };
        let mut u = Unidad {
            id,
            puerto,
            clase,
            info: base.clone(),
            serie: serie_de(&crudo),
            disco: None,
            detalle: None,
            atapi: None,
            scsi: None,
            contadores: Contadores::default(),
            registro: Vec::new(),
            ahorro: Ahorro::ComoEstaba,
            errores_enlace: 0,
        };
        if clase == Clase::Atapi {
            u.crear_optica(chip, base, &crudo)?;
        } else {
            u.crear_disco(chip, base, &crudo)?;
        }
        Ok(u)
    }

    fn crear_disco(&mut self, chip: &mut dyn Chip, base: InfoUnidad, crudo: &[u8]) -> Result<(), FalloOrden> {
        let ident = ata::identificar::interpretar_cualquiera(crudo)
            .map_err(|e| FalloOrden::nuevo(ClaseFallo::Aparato, format!("IDENTIFY inservible: {:?}", e)))?;
        let det = mas::detalle(crudo);
        let dma = chip.usa_dma(self.puerto);
        let sector = ident.tamano_logico.max(512);
        let sectores_orden = (MAX_TRANSFERENCIA as u32 / sector).min(chip.maximo_sectores(self.puerto)).max(1);
        let mut info = base;
        info.tipo = TipoUnidad::Disco;
        info.modelo = ident.modelo.clone();
        info.serie = ident.serie.clone();
        info.firmware = ident.firmware.clone();
        info.identificador = det.wwn.clone();
        info.sectores = ident.sectores;
        info.tamano_sector = sector;
        info.tamano_fisico = ident.tamano_fisico.max(sector);
        info.alineacion = ident.alineacion;
        info.rotacion = u32::from(ident.rotacion);
        info.cola = 1;
        info.limites = Limites { sectores: sectores_orden, tramos: 1, bytes_tramo: MAX_TRANSFERENCIA as u32, alineacion: 2, frontera: 0, sin_huecos: 0, profundidad: 1 };
        info.sabe |= sabe::SALUD | sabe::CRUDA_ATA;
        if ident.cache_escritura {
            info.sabe |= sabe::VACIAR;
            info.estado |= estado::CACHE_ESCRITURA;
        }
        if ident.cache_lectura {
            info.estado |= estado::CACHE_LECTURA;
        }
        if det.fua && ident.lba48 && dma {
            info.sabe |= sabe::FUA;
        }
        if ident.trim && det.bloques_trim > 0 && ident.lba48 && dma && !chip.sin_trim(self.puerto) {
            info.sabe |= sabe::DESCARTAR;
            if ident.recorte_da_ceros && ident.recorte_determinado {
                info.sabe |= sabe::DESCARTE_EN_CEROS;
            }
            info.descarte = LimitesDescarte {
                rangos: mas::RANGOS_POR_BLOQUE as u32,
                sectores: mas::SECTORES_POR_RANGO,
                granularidad: info.tamano_fisico / sector,
                alineacion: ident.alineacion,
                ceros: 0,
            };
        }
        if det.removible {
            info.sabe |= sabe::REMOVIBLE;
        }
        if ident.seguridad & 4 != 0 {
            info.estado |= estado::BLOQUEADA;
            info.notas.push(String::from("bloqueado con contraseña ATA: no se puede leer ni escribir"));
        }
        self.info = info;
        self.disco = Some(ident);
        self.detalle = Some(det);
        Ok(())
    }

    fn crear_optica(&mut self, chip: &mut dyn Chip, mut base: InfoUnidad, crudo: &[u8]) -> Result<(), FalloOrden> {
        let atapi = mas::interpretar_paquete(crudo)
            .ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "IDENTIFY PACKET DEVICE inservible"))?;
        base.modelo = atapi.modelo.clone();
        base.serie = atapi.serie.clone();
        base.firmware = atapi.firmware.clone();
        base.limites = Limites { sectores: (MAX_TRANSFERENCIA / 2048) as u32, tramos: 1, bytes_tramo: MAX_TRANSFERENCIA as u32, alineacion: 2, frontera: 0, sin_huecos: 0, profundidad: 1 };
        let mut ej = Paquetes { puerto: self.puerto, largo_cdb: atapi.largo_cdb, dma: atapi.dma && !atapi.dmadir && chip.usa_dma(self.puerto), chip };
        let rarezas = Rarezas { sin_vpd: true, sin_ata: true, modo10: true, ..Rarezas::default() };
        let unidad = UnidadScsi::descubrir(&mut ej, base, rarezas, 5_000)?
            .ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad de paquetes dice que no hay nada"))?;
        self.info = unidad.info.clone();
        self.scsi = Some(unidad);
        self.atapi = Some(atapi);
        Ok(())
    }

    /// Anota un fallo y lleva la cuenta.
    fn anotar(&mut self, linea: String) {
        if self.registro.len() >= MAX_REGISTRO {
            self.registro.remove(0);
        }
        self.registro.push(linea);
    }

    /// Manda una orden ATA y la recupera: reintenta, reinicia y baja de velocidad.
    fn mandar(&mut self, chip: &mut dyn Chip, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        let mut intento = 0u32;
        loop {
            let fallo = match chip.orden(self.puerto, t, datos) {
                Ok(r) => {
                    self.errores_enlace = 0;
                    return Ok(r);
                }
                Err(f) => f,
            };
            self.contadores.errores = self.contadores.errores.saturating_add(1);
            self.anotar(format!("orden {:#04x} en LBA {:#x}, intento {}: {}", t.r.orden, t.r.lba, intento + 1, fallo));
            let repetir = match fallo.clase {
                ClaseFallo::Enlace => {
                    self.errores_enlace += 1;
                    if self.errores_enlace >= ENLACE_MALO && let Some(que) = chip.bajar(self.puerto) {
                        self.anotar(que);
                        self.errores_enlace = 0;
                    }
                    intento < 3
                }
                ClaseFallo::Plazo => {
                    self.contadores.recuperaciones = self.contadores.recuperaciones.saturating_add(1);
                    if let Err(f) = self.reponer(chip) {
                        self.info.estado |= estado::CAIDA;
                        return Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("{}; y el reinicio falló: {}", fallo.texto, f)));
                    }
                    intento < 1
                }
                ClaseFallo::Aparato => intento < 1,
                _ => false,
            };
            if !repetir {
                return Err(fallo);
            }
            intento += 1;
            self.contadores.reintentos = self.contadores.reintentos.saturating_add(1);
        }
    }

    /// Reinicia el puerto y vuelve a programar lo que se pierde con eso.
    pub fn reponer(&mut self, chip: &mut dyn Chip) -> Result<(), FalloOrden> {
        let clase = chip.detectar(self.puerto)?;
        if clase != self.clase {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "tras el reinicio el aparato ya no está"));
        }
        let crudo = identificar(chip, self.puerto, clase)?;
        if serie_de(&crudo) != self.serie {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "en el puerto hay ahora otra unidad"));
        }
        for nota in chip.preparar(self.puerto, &crudo, clase) {
            self.anotar(nota);
        }
        if let Err(f) = self.aplicar_ahorro(chip, self.ahorro) {
            self.anotar(format!("al reponer el ahorro: {}", f));
        }
        Ok(())
    }

    pub fn ejecutar(&mut self, chip: &mut dyn Chip, que: &Que, datos: &mut Datos, plazo_ms: u32) -> Result<Respuesta, FalloOrden> {
        self.contadores.ordenes = self.contadores.ordenes.saturating_add(1);
        if self.clase == Clase::Atapi {
            return self.ejecutar_paquete(chip, que, datos);
        }
        match que {
            Que::Leer { lba, sectores } => self.mover(chip, *lba, *sectores, false, false, datos, plazo_ms),
            Que::Escribir { lba, sectores, fua } => self.mover(chip, *lba, *sectores, true, *fua, datos, plazo_ms),
            Que::Vaciar => self.vaciar(chip).map(|()| Respuesta::Nada),
            Que::Descartar(rangos) => {
                if !self.info.sabe(sabe::DESCARTAR) {
                    return Err(FalloOrden::no_soportado("descartar en este disco"));
                }
                let mut partes: Vec<(u64, u32)> = Vec::new();
                for r in rangos {
                    let fin = r.lba.checked_add(r.sectores).filter(|&f| f <= self.info.sectores);
                    if fin.is_none() {
                        return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, "un rango a descartar se sale del disco"));
                    }
                    let (mut lba, mut quedan) = (r.lba, r.sectores);
                    while quedan > 0 {
                        let n = quedan.min(u64::from(mas::SECTORES_POR_RANGO)) as u32;
                        partes.push((lba, n));
                        lba += u64::from(n);
                        quedan -= u64::from(n);
                    }
                }
                for bloque in partes.chunks(mas::RANGOS_POR_BLOQUE) {
                    let mut lista = mas::lista_trim(bloque);
                    let r = RegistrosAta { orden: mas::orden::CONJUNTO_DATOS, caracteristicas: 1, cuenta: (lista.len() / 512) as u16, aparato: 0x40, ..RegistrosAta::default() };
                    self.mandar(chip, &tarea(r, true, Protocolo::DmaEscribir, PLAZO_LARGO), &mut lista)?;
                }
                Ok(Respuesta::Nada)
            }
            Que::Cruda(Cruda::Ata { registros, protocolo, sentido, extendida }) => {
                let protocolo = match (protocolo, sentido) {
                    (ProtocoloAta::SinDatos, _) | (_, Sentido::Ninguno) => Protocolo::SinDatos,
                    (ProtocoloAta::Pio, Sentido::DelAparato) => Protocolo::PioLeer,
                    (ProtocoloAta::Pio, _) => Protocolo::PioEscribir,
                    (ProtocoloAta::Dma, Sentido::DelAparato) => Protocolo::DmaLeer,
                    (ProtocoloAta::Dma, _) => Protocolo::DmaEscribir,
                };
                if protocolo.dma() && !chip.usa_dma(self.puerto) {
                    return Err(FalloOrden::no_soportado("DMA en este puerto"));
                }
                let mut nada = Vec::new();
                let b = match datos {
                    Datos::Bytes(b) => b,
                    _ => &mut nada,
                };
                if protocolo != Protocolo::SinDatos && (b.is_empty() || b.len() % 512 != 0 || b.len() > MAX_TRANSFERENCIA) {
                    return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "una orden ATA cruda lleva sectores enteros, hasta 128 KiB"));
                }
                let plazo = if plazo_ms == 0 { PLAZO_LARGO } else { plazo_ms };
                let t = tarea(*registros, *extendida, protocolo, plazo);
                let movidos = if protocolo == Protocolo::SinDatos { 0 } else { b.len() as u64 };
                // Sin reintentos: puede no ser repetible.
                let r = chip.orden(self.puerto, &t, b)?;
                Ok(Respuesta::Cruda { respuesta: RespuestaCruda::Ata(r), movidos })
            }
            Que::Salud => Ok(Respuesta::Salud(alloc::boxed::Box::new(self.salud(chip)?))),
            _ => Err(FalloOrden::no_soportado(que.nombre())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mover(&mut self, chip: &mut dyn Chip, lba: u64, sectores: u32, escribe: bool, fua: bool, datos: &mut Datos, plazo_ms: u32) -> Result<Respuesta, FalloOrden> {
        let Some(ident) = self.disco.as_ref() else {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad no es un disco"));
        };
        let lba48 = ident.lba48;
        if lba.checked_add(u64::from(sectores)).is_none_or(|f| f > self.info.sectores) {
            return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, format!("sectores {:#x}+{} de {:#x}", lba, sectores, self.info.sectores)));
        }
        if sectores == 0 || sectores > self.info.limites.sectores {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} sectores en una orden", sectores)));
        }
        let largo = (sectores as usize).saturating_mul(self.info.tamano_sector as usize);
        let Datos::Bytes(b) = datos else {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la orden no trae sus datos en bytes"));
        };
        if b.len() < largo {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes para una orden de {}", b.len(), largo)));
        }
        if fua && !self.info.sabe(sabe::FUA) {
            return Err(FalloOrden::no_soportado("escribir al medio (FUA) en este disco"));
        }
        let dma = chip.usa_dma(self.puerto);
        let extendida = lba48 && (lba + u64::from(sectores) > 0x0fff_ffff || sectores > 256 || fua);
        let orden = match (dma, escribe, extendida) {
            (true, false, true) => ata::orden::LEER_DMA_EXT,
            (true, false, false) => ata::orden::LEER_DMA,
            (true, true, true) if fua => ata::orden::ESCRIBIR_DMA_FUA_EXT,
            (true, true, true) => ata::orden::ESCRIBIR_DMA_EXT,
            (true, true, false) => ata::orden::ESCRIBIR_DMA,
            (false, false, true) => 0x24,
            (false, false, false) => 0x20,
            (false, true, true) => 0x34,
            (false, true, false) => 0x30,
        };
        let protocolo = match (dma, escribe) {
            (true, false) => Protocolo::DmaLeer,
            (true, true) => Protocolo::DmaEscribir,
            (false, false) => Protocolo::PioLeer,
            (false, true) => Protocolo::PioEscribir,
        };
        // En 28 bits los cuatro altos de la dirección van en el registro de aparato.
        let r = RegistrosAta {
            orden,
            lba: if extendida { lba } else { lba & 0xff_ffff },
            cuenta: if !extendida && sectores == 256 { 0 } else { sectores as u16 },
            aparato: 0x40 | if extendida { 0 } else { (lba >> 24) as u8 & 0x0f },
            ..RegistrosAta::default()
        };
        let plazo = if plazo_ms == 0 { PLAZO_DATOS } else { plazo_ms };
        self.mandar(chip, &tarea(r, extendida, protocolo, plazo), &mut b[..largo])?;
        if escribe {
            self.contadores.sectores_escritos = self.contadores.sectores_escritos.saturating_add(u64::from(sectores));
        } else {
            self.contadores.sectores_leidos = self.contadores.sectores_leidos.saturating_add(u64::from(sectores));
        }
        Ok(Respuesta::Movidos(largo as u64))
    }

    pub fn vaciar(&mut self, chip: &mut dyn Chip) -> Result<(), FalloOrden> {
        let Some(ident) = self.disco.as_ref() else { return Ok(()) };
        if !ident.cache_escritura {
            return Ok(());
        }
        let extendida = ident.lba48 && ident.vaciar_ext;
        let orden = if extendida { ata::orden::VACIAR_CACHE_EXT } else { ata::orden::VACIAR_CACHE };
        let r = RegistrosAta { orden, aparato: 0x40, ..RegistrosAta::default() };
        self.mandar(chip, &tarea(r, extendida, Protocolo::SinDatos, PLAZO_LARGO), &mut []).map(|_| ())
    }

    fn salud(&mut self, chip: &mut dyn Chip) -> Result<Salud, FalloOrden> {
        let Some(det) = self.detalle.as_ref() else { return Err(FalloOrden::no_soportado("la salud de esta unidad")) };
        let (hay_smart, activo, registros) = (det.smart, det.smart_activo, det.registros);
        if !hay_smart {
            return Err(FalloOrden::no_soportado("SMART en este disco"));
        }
        if !activo {
            self.mandar(chip, &tarea(smart::registros_smart(suborden::ACTIVAR), false, Protocolo::SinDatos, PLAZO_DATOS), &mut [])?;
        }
        let mut pagina = |u: &mut Unidad, r: RegistrosAta, extendida: bool| -> Option<Vec<u8>> {
            let mut b = vec![0u8; 512];
            u.mandar(chip, &tarea(r, extendida, Protocolo::PioLeer, PLAZO_DATOS), &mut b).ok().map(|_| b)
        };
        let datos = pagina(self, smart::registros_smart(suborden::DATOS), false);
        let umbrales = pagina(self, smart::registros_smart(suborden::UMBRALES), false);
        let mut paginas: Vec<(u8, Vec<u8>)> = Vec::new();
        if registros {
            for p in smart::PAGINAS_ESTADISTICAS {
                if let Some(b) = pagina(self, smart::registros_registro(smart::REGISTRO_ESTADISTICAS, u16::from(p)), true) {
                    paginas.push((p, b));
                }
            }
        }
        let estado_smart = tarea(smart::registros_smart(suborden::ESTADO), false, Protocolo::SinDatos, PLAZO_DATOS);
        let veredicto = self.mandar(chip, &estado_smart, &mut []).ok().and_then(|r| smart::veredicto(&r));
        if datos.is_none() && veredicto.is_none() {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "el disco no contestó ni sus datos ni su veredicto SMART"));
        }
        Ok(smart::salud(datos.as_deref(), umbrales.as_deref(), veredicto, |p| paginas.iter().find(|x| x.0 == p).map(|x| x.1.as_slice())))
    }

    pub fn ahorrar(&mut self, chip: &mut dyn Chip, cuanto: Ahorro) -> Result<(), FalloOrden> {
        self.aplicar_ahorro(chip, cuanto)?;
        if cuanto != Ahorro::DormirYa {
            self.ahorro = cuanto;
        }
        Ok(())
    }

    /// APM y el temporizador de reposo (IDLE, en pasos de 5 s).
    fn aplicar_ahorro(&mut self, chip: &mut dyn Chip, cuanto: Ahorro) -> Result<(), FalloOrden> {
        if self.clase != Clase::Ata {
            return match cuanto {
                Ahorro::ComoEstaba | Ahorro::Ninguno => Ok(()),
                _ => Err(FalloOrden::no_soportado("el ahorro de energía en una unidad de paquetes")),
            };
        }
        let apm = self.detalle.as_ref().is_some_and(|d| d.apm);
        let (nivel, reposo) = match cuanto {
            Ahorro::ComoEstaba => return Ok(()),
            Ahorro::DormirYa => return chip.orden(self.puerto, &simple(mas::orden::REPOSO_YA, 0, 0), &mut []).map(|_| ()),
            Ahorro::Ninguno => (None, 0),
            Ahorro::Medio => (Some(0x80), 240),
            Ahorro::Maximo => (Some(0x01), 120),
        };
        if apm {
            let t = match nivel {
                Some(n) => simple(mas::orden::FIJAR_CARACTERISTICA, caracteristica::AHORRO_SI, n),
                None => simple(mas::orden::FIJAR_CARACTERISTICA, caracteristica::AHORRO_NO, 0),
            };
            chip.orden(self.puerto, &t, &mut []).map_err(|e| e.en("SET FEATURES APM"))?;
        }
        chip.orden(self.puerto, &simple(0xe3, 0, reposo), &mut []).map_err(|e| e.en("IDLE"))?;
        Ok(())
    }

    fn ejecutar_paquete(&mut self, chip: &mut dyn Chip, que: &Que, datos: &mut Datos) -> Result<Respuesta, FalloOrden> {
        let puerto = self.puerto;
        let (largo_cdb, admite) = self.atapi.as_ref().map_or((12, false), |a| (a.largo_cdb, a.dma && !a.dmadir));
        let dma = admite && chip.usa_dma(puerto);
        let Some(scsi) = self.scsi.as_ref() else { return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la unidad no se terminó de reconocer")) };
        let mut ej = Paquetes { puerto, largo_cdb, dma, chip };
        if matches!(que, Que::Salud) {
            return scsi.salud(&mut ej).map(|s| Respuesta::Salud(alloc::boxed::Box::new(s)));
        }
        let Some(mut comando) = scsi.traducir(que)? else { return Ok(Respuesta::Nada) };
        let mut intento = 0;
        loop {
            let mut nada = Vec::new();
            let b: &mut Vec<u8> = if !comando.parametros.is_empty() {
                &mut comando.parametros
            } else {
                match datos {
                    Datos::Bytes(b) => b,
                    _ => &mut nada,
                }
            };
            let largo = b.len() as u32;
            let traslado = match comando.direccion {
                Sentido::Ninguno => Traslado::Ninguno,
                Sentido::DelAparato => Traslado::Leer(b),
                Sentido::AlAparato => Traslado::Escribir(b),
            };
            let r = ej.ejecutar(&comando.cdb, traslado, comando.plazo_ms)?;
            match scsi.interpretar(que, &r, largo, intento) {
                Accion::Terminar(x) => {
                    if x.is_err() {
                        self.contadores.errores = self.contadores.errores.saturating_add(1);
                    }
                    return x;
                }
                Accion::Reintentar { tras_ms } => controlador::espera::pausa_ms(u64::from(tras_ms)),
                Accion::Arrancar => {
                    ej.ejecutar(&cdb::arrancar(true, false), Traslado::Ninguno, PLAZO_LARGO)?;
                }
            }
            intento += 1;
            self.contadores.reintentos = self.contadores.reintentos.saturating_add(1);
        }
    }

    /// En una removible, `true` si cambió el medio.
    pub fn revisar_medio(&mut self, chip: &mut dyn Chip) -> bool {
        let puerto = self.puerto;
        let largo_cdb = self.atapi.as_ref().map_or(12, |a| a.largo_cdb);
        let Some(scsi) = self.scsi.as_mut() else { return false };
        let mut ej = Paquetes { puerto, largo_cdb, dma: false, chip };
        if !matches!(scsi.revisar_medio(&mut ej), Ok(true)) {
            return false;
        }
        self.info = scsi.info.clone();
        true
    }
}

/// Las órdenes SCSI por PACKET.
struct Paquetes<'a> {
    chip: &'a mut dyn Chip,
    puerto: usize,
    largo_cdb: usize,
    dma: bool,
}

impl Ejecutor for Paquetes<'_> {
    fn ejecutar(&mut self, orden: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        if orden.len() > self.largo_cdb || self.largo_cdb > 16 {
            return Err(FalloOrden::no_soportado("una orden SCSI más larga que las de esta unidad"));
        }
        let mut paquete = [0u8; 16];
        for (d, o) in paquete.iter_mut().zip(orden) {
            *d = *o;
        }
        let paquete = &paquete[..self.largo_cdb.max(12)];
        let mut copia;
        let (sentido, b): (Sentido, &mut [u8]) = match datos {
            Traslado::Ninguno => (Sentido::Ninguno, &mut []),
            Traslado::Leer(b) => (Sentido::DelAparato, b),
            Traslado::Escribir(b) => {
                copia = b.to_vec();
                (Sentido::AlAparato, &mut copia)
            }
        };
        if b.len() > MAX_TRANSFERENCIA {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "más de 128 KiB en una orden"));
        }
        let pedido = b.len();
        // Las transferencias cortas o impares van por PIO: muchas lectoras las hacen mal por DMA.
        let dma = self.dma && pedido >= 2048 && pedido % 4 == 0;
        let corte = self.chip.corte();
        let mut mandar = || self.chip.paquete(self.puerto, paquete, sentido, b, dma, plazo_ms);
        let f = match &corte {
            Some(c) => c.durante(mandar)?,
            None => mandar()?,
        };
        let resto = pedido.saturating_sub(f.movidos) as u32;
        if f.estado & crate::estado::ERR == 0 {
            return Ok(Resultado { estado: 0, sentido: Vec::new(), resto });
        }
        let mut datos_sentido = vec![0u8; 18];
        let mut pedir = [0u8; 16];
        pedir[0] = 0x03;
        pedir[4] = 18;
        let s = self.chip.paquete(self.puerto, &pedir[..self.largo_cdb.max(12)], Sentido::DelAparato, &mut datos_sentido, false, PLAZO_CORTO)?;
        if s.estado & crate::estado::ERR != 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la orden {:#04x} falló (error {:#04x}) y REQUEST SENSE también", paquete[0], f.error)));
        }
        datos_sentido.truncate(s.movidos.min(18));
        // 0x02: CHECK CONDITION.
        Ok(Resultado { estado: 2, sentido: datos_sentido, resto })
    }
}
