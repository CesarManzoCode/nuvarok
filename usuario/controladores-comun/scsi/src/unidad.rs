//! Una unidad SCSI de punta a punta: reconocerla, traducir las órdenes del
//! servicio y decidir qué hacer con cada resultado.
//!
//! `descubrir`, `revisar_medio` y `salud` hacen varias órdenes seguidas por un
//! `Ejecutor`, que las espera: van al arrancar, al aparecer una unidad o cuando
//! no hay apuro. El camino de los datos no espera nada: `traducir` da un
//! `Comando`, el controlador lo manda como pueda y pasa lo que contestó por
//! `interpretar`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::espera;
use controlador::familias::almacenamiento::{
    ClaseFallo, Cruda, FalloOrden, InfoUnidad, LimitesDescarte, Medio, ProtocoloAta, Que, RegistrosAta, Respuesta, RespuestaCruda, Salud,
    Sentido as Direccion, TipoUnidad, estado as en, sabe,
};

use crate::cdb::{self, Cdb, Valores};
use crate::datos::{self, Aprovisionamiento, Capacidad, Inquiry, LimitesBloque, Modo, pagina, registro, tipo, vpd};
use crate::sentido::{Sentido, clave};
use crate::{be16, byte, estado, mmc};

/// Los datos de una orden que se espera.
pub enum Traslado<'a> {
    Ninguno,
    Leer(&'a mut [u8]),
    Escribir(&'a [u8]),
}

/// Lo que contestó el aparato.
#[derive(Clone, Debug, Default)]
pub struct Resultado {
    /// `estado::*`.
    pub estado: u8,
    pub sentido: Vec<u8>,
    /// Bytes pedidos que no se movieron.
    pub resto: u32,
}

/// Manda una orden y la espera. Un `Err` es que no llegó a contestar (se fue,
/// venció, falló el transporte); un estado que no es bueno va en el `Ok`.
pub trait Ejecutor {
    fn ejecutar(&mut self, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden>;
}

/// Lo que un aparato concreto hace mal, para no pedírselo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rarezas {
    /// No tiene páginas VPD o se cuelga con ellas.
    pub sin_vpd: bool,
    /// No conoce READ CAPACITY (16), o se cuelga.
    pub sin_capacidad16: bool,
    /// Contesta la cantidad de sectores en vez del último.
    pub capacidad_de_mas: bool,
    /// Se cuelga con MODE SENSE.
    pub sin_modo: bool,
    /// Solo entiende las formas de 10 bytes de MODE SENSE (ATAPI, UFS).
    pub modo10: bool,
    /// Se cuelga o miente con SYNCHRONIZE CACHE.
    pub sin_vaciar: bool,
    pub sin_descarte: bool,
    /// Dice estar protegido y no lo está.
    pub ignorar_proteccion: bool,
    /// Lleva órdenes ATA adentro aunque no anuncie la página 0x89.
    pub ata: bool,
    /// No lleva órdenes ATA, o se cuelga con ellas.
    pub sin_ata: bool,
    /// Sectores por orden como mucho; 0 = los que diga.
    pub maximo_sectores: u32,
}

/// Con qué se descarta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Descarte {
    #[default]
    No,
    Rangos,
    Repetir16,
    Repetir10,
}

/// Una orden lista para mandar.
#[derive(Clone, Debug)]
pub struct Comando {
    pub cdb: Cdb,
    /// Lo que va con la orden y no viene del servicio (la lista de UNMAP). Si no
    /// está vacío, son estos los datos que se mandan.
    pub parametros: Vec<u8>,
    pub direccion: Direccion,
    pub plazo_ms: u32,
}

/// Qué hacer con un resultado.
#[derive(Clone, Debug)]
pub enum Accion {
    Terminar(Result<Respuesta, FalloOrden>),
    /// Mandarla de nuevo, después de una pausa.
    Reintentar { tras_ms: u32 },
    /// Mandar `cdb::arrancar(true, false)` y repetir la orden.
    Arrancar,
}

/// Veces que `interpretar` manda repetir una orden.
pub const MAX_INTENTOS: u32 = 6;

pub const PLAZO_CORTO_MS: u32 = 10_000;
pub const PLAZO_DATOS_MS: u32 = 30_000;
/// Arrancar un motor, vaciar una caché grande, cerrar una bandeja.
pub const PLAZO_LARGO_MS: u32 = 60_000;

pub struct UnidadScsi {
    pub info: InfoUnidad,
    pub inquiry: Inquiry,
    rarezas: Rarezas,
    descarte: Descarte,
    /// Más de 2^32 sectores o con protección: solo las formas de 16 bytes.
    larga: bool,
}

/// Un resultado que no es bueno, como fallo.
pub fn fallo_de(que: &str, r: &Resultado) -> FalloOrden {
    let cruda = RespuestaCruda::Scsi { estado: r.estado, sentido: r.sentido.clone(), resto: r.resto };
    let (clase, lba, texto) = match (r.estado, Sentido::leer(&r.sentido)) {
        (estado::REVISAR, Some(s)) => (s.clase(), s.informacion, s.texto()),
        (estado::REVISAR, None) if r.sentido.is_empty() => (ClaseFallo::Aparato, None, String::from("CHECK CONDITION sin datos de sentido")),
        (estado::REVISAR, None) => (ClaseFallo::Aparato, None, format!("datos de sentido que no son de la norma: {:02x?}", r.sentido)),
        (estado::RESERVADA, _) => (ClaseFallo::Reservada, None, String::from(estado::nombre(r.estado))),
        (estado::OCUPADO | estado::COLA_LLENA, _) => (ClaseFallo::NoLista, None, String::from(estado::nombre(r.estado))),
        (estado::ABORTADA, _) => (ClaseFallo::Cancelada, None, String::from(estado::nombre(r.estado))),
        (e, _) => (ClaseFallo::Aparato, None, format!("{} ({:#04x})", estado::nombre(e), e)),
    };
    FalloOrden::nuevo(clase, texto).en(que).en_lba(lba).con_respuesta(cruda)
}

/// Pide `largo` bytes y da los que llegaron. Repite tras una «atención».
pub fn pedir(ej: &mut dyn Ejecutor, que: &str, cdb: Cdb, largo: usize) -> Result<Vec<u8>, FalloOrden> {
    let mut b = vec![0u8; largo];
    let mut intento = 0;
    loop {
        let r = ej.ejecutar(&cdb, Traslado::Leer(&mut b), PLAZO_CORTO_MS)?;
        if r.estado == estado::BIEN {
            b.truncate(largo.saturating_sub(r.resto as usize));
            return Ok(b);
        }
        intento += 1;
        let atencion = Sentido::leer(&r.sentido).is_some_and(|s| s.clave == clave::ATENCION);
        if !(atencion || r.estado == estado::OCUPADO) || intento >= MAX_INTENTOS {
            return Err(fallo_de(que, &r));
        }
        if r.estado == estado::OCUPADO {
            espera::pausa_ms(100);
        }
    }
}

/// Lo que se supo del medio.
enum Listo {
    Si,
    SinMedio,
    No(FalloOrden),
}

impl UnidadScsi {
    /// Reconoce lo que hay en un LUN; `None` si no hay nada. `base` trae lo que
    /// ya sabe el controlador: transporte, lugar, límites y órdenes crudas.
    /// `espera_ms`: cuánto darle para que termine de prepararse; si no alcanza,
    /// queda sin sectores y `revisar_medio` lo completa después.
    pub fn descubrir(ej: &mut dyn Ejecutor, base: InfoUnidad, rarezas: Rarezas, espera_ms: u32) -> Result<Option<UnidadScsi>, FalloOrden> {
        let mut crudo = pedir(ej, "INQUIRY", cdb::inquiry(36), 36)?;
        let Some(inquiry) = Inquiry::leer(&crudo) else {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("INQUIRY contestó {} bytes", crudo.len())));
        };
        if !inquiry.existe() {
            return Ok(None);
        }
        let mas = 5 + usize::from(byte(&crudo, 4));
        if mas > 36 && inquiry.version >= 3 && !rarezas.sin_vpd && let Ok(todo) = pedir(ej, "INQUIRY", cdb::inquiry(mas as u16), mas) {
            crudo = todo;
        }
        let mut info = InfoUnidad {
            tipo: match inquiry.tipo {
                tipo::DISCO | tipo::UNA_ESCRITURA | tipo::MAGNETOOPTICO | tipo::DISCO_SIMPLE => TipoUnidad::Disco,
                tipo::OPTICA => TipoUnidad::Optica,
                tipo::CINTA => TipoUnidad::Cinta,
                otro => TipoUnidad::Otra(otro),
            },
            identificacion: crudo,
            sabe: base.sabe | sabe::CRUDA_SCSI,
            ..base
        };
        for (campo, valor) in [(&mut info.fabricante, &inquiry.fabricante), (&mut info.modelo, &inquiry.modelo), (&mut info.firmware, &inquiry.revision)] {
            if campo.is_empty() {
                campo.clone_from(valor);
            }
        }
        if inquiry.removible {
            info.sabe |= sabe::REMOVIBLE;
        }
        if inquiry.removible || info.tipo == TipoUnidad::Optica {
            info.sabe |= sabe::EXPULSAR;
        }
        let mut u = UnidadScsi { info, inquiry, rarezas, descarte: Descarte::No, larga: false };
        u.leer_vpd(ej);
        if !matches!(u.info.tipo, TipoUnidad::Otra(_)) {
            u.info.sabe |= sabe::SALUD;
        }
        u.completar(ej, espera_ms)?;
        Ok(Some(u))
    }

    /// Las páginas VPD. Son un adorno: que falle una no impide usar la unidad.
    fn leer_vpd(&mut self, ej: &mut dyn Ejecutor) {
        // Antes de SPC-3 muchas no existen y algún puente USB se cuelga.
        if self.rarezas.sin_vpd || self.inquiry.version < 3 {
            return;
        }
        let mut leer = |p: u8, largo: u16| -> Option<Vec<u8>> {
            let b = pedir(ej, "INQUIRY VPD", cdb::inquiry_vpd(p, largo), usize::from(largo)).ok()?;
            datos::cuerpo_vpd(&b, p).map(|c| c.to_vec())
        };
        let Some(lista) = leer(vpd::LISTA, 252) else { return };
        let tiene = |p: u8| lista.contains(&p);
        if tiene(vpd::SERIE) && self.info.serie.is_empty() && let Some(c) = leer(vpd::SERIE, 252) {
            self.info.serie = datos::texto(&c);
        }
        if tiene(vpd::IDENTIFICACION) && self.info.identificador.is_empty() && let Some(c) = leer(vpd::IDENTIFICACION, 252) {
            self.info.identificador = datos::identificador(&c).unwrap_or_default();
        }
        if self.info.tipo == TipoUnidad::Disco {
            if tiene(vpd::LIMITES) && let Some(c) = leer(vpd::LIMITES, 64) {
                self.aplicar_limites(&LimitesBloque::leer(&c));
            }
            if tiene(vpd::CARACTERISTICAS) && let Some(c) = leer(vpd::CARACTERISTICAS, 64) {
                self.info.rotacion = datos::rotacion(&c);
            }
            if tiene(vpd::APROVISIONAMIENTO) && let Some(c) = leer(vpd::APROVISIONAMIENTO, 64) {
                self.aplicar_descarte(Aprovisionamiento::leer(&c));
            }
        }
        if tiene(vpd::ATA) || self.rarezas.ata {
            self.info.sabe |= sabe::CRUDA_ATA;
        }
        if self.rarezas.sin_ata {
            self.info.sabe &= !sabe::CRUDA_ATA;
        }
    }

    fn aplicar_limites(&mut self, l: &LimitesBloque) {
        let limites = &mut self.info.limites;
        if l.maximo != 0 {
            limites.sectores = limites.sectores.min(l.maximo);
        }
        self.info.optimo = if l.optimo != 0 { l.optimo } else { u32::from(l.granularidad_optima) };
        self.info.descarte = LimitesDescarte {
            // Una lista de más de una página no la acepta cualquiera.
            rangos: l.descarte_rangos.min(255),
            sectores: l.descarte_sectores,
            granularidad: l.descarte_granularidad,
            alineacion: l.descarte_alineacion,
            ceros: u32::try_from(l.repetir).unwrap_or(u32::MAX),
        };
    }

    fn aplicar_descarte(&mut self, a: Aprovisionamiento) {
        let d = &mut self.info.descarte;
        self.descarte = if self.rarezas.sin_descarte {
            Descarte::No
        } else if a.descartar && d.rangos != 0 && d.sectores != 0 {
            Descarte::Rangos
        } else if a.repetir16 {
            Descarte::Repetir16
        } else if a.repetir10 {
            Descarte::Repetir10
        } else {
            Descarte::No
        };
        match self.descarte {
            Descarte::No => *d = LimitesDescarte { ceros: d.ceros, ..LimitesDescarte::default() },
            Descarte::Rangos => {}
            // De a un rango; sin límite dicho, uno que acepta cualquiera.
            Descarte::Repetir16 => (d.rangos, d.sectores) = (1, if d.ceros != 0 { d.ceros } else { 0xffff }),
            Descarte::Repetir10 => (d.rangos, d.sectores) = (1, if d.ceros != 0 { d.ceros.min(0xffff) } else { 0xffff }),
        }
        if self.descarte != Descarte::No {
            self.info.sabe |= sabe::DESCARTAR;
            if a.ceros {
                self.info.sabe |= sabe::DESCARTE_EN_CEROS;
            }
        }
    }

    /// Espera a que esté lista, arrancándola si lo pide.
    fn preparar(&mut self, ej: &mut dyn Ejecutor, espera_ms: u32) -> Result<Listo, FalloOrden> {
        let (mut pasado, mut arrancada) = (0u32, false);
        loop {
            let r = ej.ejecutar(&cdb::prueba_lista(), Traslado::Ninguno, PLAZO_CORTO_MS)?;
            if r.estado == estado::BIEN {
                return Ok(Listo::Si);
            }
            let f = fallo_de("TEST UNIT READY", &r);
            let s = Sentido::leer(&r.sentido).unwrap_or_default();
            let mut pausa = 100;
            match (f.clase, s.asc, s.ascq) {
                (ClaseFallo::SinMedio, ..) => return Ok(Listo::SinMedio),
                (_, 0x04, 0x02) if !arrancada => {
                    arrancada = true;
                    ej.ejecutar(&cdb::arrancar(true, false), Traslado::Ninguno, PLAZO_LARGO_MS)?;
                }
                // Necesita a alguien, o tiene para horas.
                (_, 0x04, 0x03 | 0x04 | 0x1b) => return Ok(Listo::No(f)),
                (ClaseFallo::MedioCambiado, ..) => pausa = 10,
                (ClaseFallo::NoLista, ..) => {}
                _ => return Ok(Listo::No(f)),
            }
            if pasado >= espera_ms {
                return Ok(Listo::No(f));
            }
            espera::pausa_ms(u64::from(pausa));
            pasado = pasado.saturating_add(pausa);
        }
    }

    /// Lo que depende del medio: tamaño, protección, caché.
    fn completar(&mut self, ej: &mut dyn Ejecutor, espera_ms: u32) -> Result<(), FalloOrden> {
        if !matches!(self.info.tipo, TipoUnidad::Disco | TipoUnidad::Optica) {
            return Ok(());
        }
        let listo = self.preparar(ej, espera_ms)?;
        self.info.estado &= !(en::SIN_MEDIO | en::SOLO_LECTURA | en::CACHE_ESCRITURA | en::CACHE_LECTURA | en::PROTECCION);
        self.info.notas.clear();
        match listo {
            Listo::Si => {}
            Listo::SinMedio => {
                self.info.estado |= en::SIN_MEDIO;
                self.info.sectores = 0;
                return Ok(());
            }
            Listo::No(f) => {
                self.info.sectores = 0;
                self.info.notas.push(format!("{}", f));
                return Ok(());
            }
        }
        self.leer_capacidad(ej)?;
        self.leer_modo(ej);
        if self.info.tipo == TipoUnidad::Optica {
            self.leer_disco(ej);
        }
        self.info.sabe &= !(sabe::CEROS | sabe::VACIAR);
        if !self.rarezas.sin_vaciar && !self.info.esta(en::SOLO_LECTURA) {
            self.info.sabe |= sabe::VACIAR;
        }
        // Solo si dijo hasta cuánto: sin esa página no se sabe si la acepta.
        if self.info.tipo == TipoUnidad::Disco && self.info.descarte.ceros != 0 && !self.info.esta(en::SOLO_LECTURA) {
            self.info.sabe |= sabe::CEROS;
        }
        Ok(())
    }

    fn leer_capacidad(&mut self, ej: &mut dyn Ejecutor) -> Result<(), FalloOrden> {
        // La de 16 trae más, pero solo los aparatos de SBC-3 la tienen seguro.
        let primero16 = self.inquiry.version >= 5 && !self.rarezas.sin_capacidad16 && self.info.tipo == TipoUnidad::Disco;
        let larga = |ej: &mut dyn Ejecutor| pedir(ej, "READ CAPACITY(16)", cdb::capacidad16(32), 32).map(|b| Capacidad::leer16(&b));
        let mut c = if primero16 { larga(ej).ok().flatten() } else { None };
        if c.is_none() {
            c = Capacidad::leer10(&pedir(ej, "READ CAPACITY(10)", cdb::capacidad10(), 8)?);
            if c.is_some_and(|c| c.sectores > u64::from(u32::MAX)) && !self.rarezas.sin_capacidad16 {
                c = larga(ej)?;
            }
        }
        let Some(mut c) = c else {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, "READ CAPACITY contestó de menos"));
        };
        if self.rarezas.capacidad_de_mas {
            c.sectores = c.sectores.saturating_sub(1);
        }
        // Alguna óptica dice 0, o un tamaño de audio, con el disco puesto.
        if self.info.tipo == TipoUnidad::Optica && !matches!(c.tamano, 512 | 1024 | 2048 | 4096) {
            c.tamano = 2048;
        }
        if c.tamano < 512 || !c.tamano.is_power_of_two() {
            return Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, format!("sectores de {} bytes: solo se usan potencias de dos desde 512", c.tamano)));
        }
        self.larga = c.sectores > 1 << 32 || c.proteccion != 0;
        if c.proteccion != 0 {
            self.info.estado |= en::PROTECCION;
            self.info.notas.push(format!("protección de datos de tipo {} (la comprueba la unidad)", c.proteccion));
        }
        self.info.sectores = c.sectores;
        self.info.tamano_sector = c.tamano;
        self.info.tamano_fisico = c.tamano.checked_shl(u32::from(c.exponente_fisico)).filter(|&t| t >= c.tamano).unwrap_or(c.tamano);
        self.info.alineacion = u32::from(c.alineacion);
        if self.rarezas.maximo_sectores != 0 {
            self.info.limites.sectores = self.info.limites.sectores.min(self.rarezas.maximo_sectores);
        }
        Ok(())
    }

    /// Protección contra escritura y caché. Sin contestar, se la da por escribible.
    fn leer_modo(&mut self, ej: &mut dyn Ejecutor) {
        if self.rarezas.sin_modo {
            return;
        }
        let corto = !self.rarezas.modo10 && self.info.tipo != TipoUnidad::Optica;
        let mut leer = |codigo: u8, largo: u8| -> Option<(Modo, Vec<u8>)> {
            if corto {
                let b = pedir(ej, "MODE SENSE(6)", cdb::modo6(codigo, 0, Valores::Actuales, false, largo), usize::from(largo)).ok()?;
                Some((Modo::leer6(&b)?, b))
            } else {
                let b = pedir(ej, "MODE SENSE(10)", cdb::modo10(codigo, 0, Valores::Actuales, false, u16::from(largo)), usize::from(largo)).ok()?;
                Some((Modo::leer10(&b)?, b))
            }
        };
        let con_cache = leer(pagina::CACHE, 192);
        let Some((modo, b)) = con_cache.or_else(|| leer(pagina::TODAS, 192)) else { return };
        if modo.protegida && !self.rarezas.ignorar_proteccion {
            self.info.estado |= en::SOLO_LECTURA;
        }
        if modo.fua {
            self.info.sabe |= sabe::FUA;
        }
        if let Some(p) = modo.pagina(&b, pagina::CACHE) {
            let (escritura, lectura) = datos::cache(p);
            if escritura {
                self.info.estado |= en::CACHE_ESCRITURA;
            }
            if lectura {
                self.info.estado |= en::CACHE_LECTURA;
            }
        }
    }

    /// Qué disco tiene una óptica y si se escribe por sectores.
    fn leer_disco(&mut self, ej: &mut dyn Ejecutor) {
        /// «Random Writable»: DVD-RAM, DVD+RW y BD-RE.
        const ESCRIBIBLE: u16 = 0x0020;
        let c = pedir(ej, "GET CONFIGURATION", mmc::configuracion(false, 0, 512), 512).map(|b| mmc::Configuracion::leer(&b)).unwrap_or_default();
        if !c.vigentes.contains(&ESCRIBIBLE) {
            self.info.estado |= en::SOLO_LECTURA;
        }
        if c.perfil != 0 {
            self.info.notas.push(format!("disco puesto: {}", mmc::nombre_perfil(c.perfil)));
        }
    }

    /// Una sola orden para saber si hace falta `revisar_medio`: hay o no hay
    /// medio al revés de lo que se sabía, o la unidad avisa que algo cambió.
    pub fn medio_cambio(&self, ej: &mut dyn Ejecutor) -> Result<bool, FalloOrden> {
        let r = ej.ejecutar(&cdb::prueba_lista(), Traslado::Ninguno, PLAZO_CORTO_MS)?;
        if r.estado == estado::BIEN {
            return Ok(self.info.sectores == 0);
        }
        let sin_medio = fallo_de("TEST UNIT READY", &r).clase == ClaseFallo::SinMedio;
        let atencion = Sentido::leer(&r.sentido).is_some_and(|s| s.clave == clave::ATENCION);
        Ok(atencion || (sin_medio && !self.info.esta(en::SIN_MEDIO)))
    }

    /// Vuelve a mirar el medio. `true` si cambió algo de `info`.
    pub fn revisar_medio(&mut self, ej: &mut dyn Ejecutor) -> Result<bool, FalloOrden> {
        let resumen = |i: &InfoUnidad| (i.sectores, i.tamano_sector, i.estado, i.notas.clone());
        let antes = resumen(&self.info);
        self.completar(ej, 0)?;
        Ok(resumen(&self.info) != antes)
    }

    /// La orden SCSI que hace lo pedido; `None` si no hay nada que mandar.
    /// `Salud` no es una sola orden: va por `salud`.
    pub fn traducir(&self, que: &Que) -> Result<Option<Comando>, FalloOrden> {
        let orden = |cdb: Cdb, direccion: Direccion, plazo_ms: u32| Ok(Some(Comando { cdb, parametros: Vec::new(), direccion, plazo_ms }));
        match que {
            Que::Leer { lba, sectores } | Que::Escribir { lba, sectores, .. } => {
                self.exigir_rango(*lba, u64::from(*sectores))?;
                match que {
                    Que::Escribir { fua, .. } => {
                        self.exigir_escribible()?;
                        orden(cdb::escribir(*lba, *sectores, *fua, self.larga), Direccion::AlAparato, PLAZO_DATOS_MS)
                    }
                    _ => orden(cdb::leer(*lba, *sectores, false, self.larga), Direccion::DelAparato, PLAZO_DATOS_MS),
                }
            }
            Que::Vaciar if !self.info.sabe(sabe::VACIAR) => Ok(None),
            Que::Vaciar => orden(cdb::vaciar(), Direccion::Ninguno, PLAZO_LARGO_MS),
            Que::Descartar(rangos) => {
                self.exigir_escribible()?;
                for r in rangos {
                    self.exigir_rango(r.lba, r.sectores)?;
                }
                self.descartar(&datos::partir_rangos(rangos, self.info.descarte.sectores))
            }
            Que::Ceros { lba, sectores, liberar } => {
                self.exigir_escribible()?;
                self.exigir_rango(*lba, u64::from(*sectores))?;
                if !self.info.sabe(sabe::CEROS) {
                    return Err(FalloOrden::no_soportado("escribir ceros sin mandarlos"));
                }
                Ok(Some(self.repetir(*lba, *sectores, *liberar && self.descarte == Descarte::Repetir16)))
            }
            Que::Cruda(Cruda::Scsi { cdb, sentido }) => {
                orden(cdb_de(cdb).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Argumento, format!("un CDB de {} bytes", cdb.len())))?, *sentido, PLAZO_LARGO_MS)
            }
            Que::Cruda(Cruda::Ata { registros, protocolo, sentido, extendida }) if self.info.sabe(sabe::CRUDA_ATA) => {
                orden(cdb::ata16(registros, *protocolo, *sentido, *extendida), *sentido, PLAZO_LARGO_MS)
            }
            Que::Medio(m) => orden(
                match m {
                    Medio::Expulsar => cdb::arrancar(false, true),
                    Medio::Cargar => cdb::arrancar(true, true),
                    Medio::Bloquear(b) => cdb::bloquear_medio(*b),
                },
                Direccion::Ninguno,
                PLAZO_LARGO_MS,
            ),
            Que::Cruda(_) | Que::Salud => Err(FalloOrden::no_soportado(que.nombre())),
        }
    }

    fn exigir_rango(&self, lba: u64, sectores: u64) -> Result<(), FalloOrden> {
        if self.info.esta(en::SIN_MEDIO) {
            return Err(FalloOrden::nuevo(ClaseFallo::SinMedio, "no hay medio puesto"));
        }
        if sectores == 0 || lba.checked_add(sectores).is_none_or(|fin| fin > self.info.sectores) {
            let texto = format!("{} sectores desde el {} en una unidad de {}", sectores, lba, self.info.sectores);
            return Err(FalloOrden::nuevo(ClaseFallo::FueraDeRango, texto));
        }
        Ok(())
    }

    fn exigir_escribible(&self) -> Result<(), FalloOrden> {
        if self.info.esta(en::SOLO_LECTURA) {
            return Err(FalloOrden::nuevo(ClaseFallo::SoloLectura, "la unidad está protegida contra escritura"));
        }
        Ok(())
    }

    fn descartar(&self, rangos: &[(u64, u32)]) -> Result<Option<Comando>, FalloOrden> {
        if rangos.is_empty() {
            return Ok(None);
        }
        if self.descarte == Descarte::No {
            return Err(FalloOrden::no_soportado("descartar"));
        }
        if rangos.len() > self.info.descarte.rangos as usize {
            let texto = format!("{} rangos y la unidad admite {} por orden", rangos.len(), self.info.descarte.rangos);
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, texto));
        }
        let (lba, n) = rangos[0];
        Ok(Some(match self.descarte {
            Descarte::Rangos => {
                let parametros = datos::lista_descarte(rangos);
                Comando { cdb: cdb::descartar(parametros.len() as u16), parametros, direccion: Direccion::AlAparato, plazo_ms: PLAZO_LARGO_MS }
            }
            _ => self.repetir(lba, n, true),
        }))
    }

    /// WRITE SAME de un sector de ceros.
    fn repetir(&self, lba: u64, sectores: u32, liberar: bool) -> Comando {
        let cdb = match (u32::try_from(lba), u16::try_from(sectores)) {
            (Ok(lba), Ok(n)) if self.descarte != Descarte::Repetir16 && !self.larga => cdb::repetir10(lba, n, liberar),
            _ => cdb::repetir16(lba, sectores, liberar),
        };
        Comando { cdb, parametros: vec![0; self.info.tamano_sector as usize], direccion: Direccion::AlAparato, plazo_ms: PLAZO_LARGO_MS }
    }

    /// Qué hacer con lo que contestó una orden de `largo` bytes. `intento` cuenta
    /// desde 0 las veces que ya se repitió.
    pub fn interpretar(&self, que: &Que, r: &Resultado, largo: u32, intento: u32) -> Accion {
        let movidos = u64::from(largo.saturating_sub(r.resto));
        let s = Sentido::leer(&r.sentido);
        if let Que::Cruda(c) = que {
            return Accion::Terminar(terminar_cruda(c, r, s.as_ref(), movidos));
        }
        // «Recuperado» trae los datos buenos, y algún puente contesta REVISAR sin fallo.
        let sin_fallo = r.estado == estado::REVISAR && s.is_some_and(|s| matches!(s.clave, clave::NINGUNA | clave::RECUPERADO) && !s.diferido);
        if matches!(r.estado, estado::BIEN | estado::CONDICION_CUMPLIDA) || sin_fallo {
            let mueve = matches!(que, Que::Leer { .. } | Que::Escribir { .. });
            if mueve && r.resto != 0 {
                let f = FalloOrden::nuevo(ClaseFallo::Enlace, format!("se movieron {} bytes de {}", movidos, largo)).en(que.nombre());
                return if intento < MAX_INTENTOS { Accion::Reintentar { tras_ms: 0 } } else { Accion::Terminar(Err(f)) };
            }
            return Accion::Terminar(Ok(if mueve { Respuesta::Movidos(movidos) } else { Respuesta::Nada }));
        }
        let fallo = fallo_de(que.nombre(), r);
        if intento >= MAX_INTENTOS {
            return Accion::Terminar(Err(fallo.en(&format!("tras {} intentos", intento + 1))));
        }
        match (r.estado, s) {
            (estado::OCUPADO | estado::COLA_LLENA, _) => Accion::Reintentar { tras_ms: 20 << intento.min(6) },
            (estado::ABORTADA, _) => Accion::Reintentar { tras_ms: 0 },
            (estado::REVISAR, Some(s)) => match (s.clave, s.asc, s.ascq) {
                (_, 0x04, 0x02) => Accion::Arrancar,
                (_, 0x04, 0x01) => Accion::Reintentar { tras_ms: 1000 },
                // Una escritura que ya se dio por buena se perdió: repetir esta no la trae.
                _ if s.diferido => Accion::Terminar(Err(fallo)),
                // El medio puede ser otro: no se escribe a ciegas en él.
                (clave::ATENCION, 0x28, _) if self.info.sabe(sabe::REMOVIBLE) => Accion::Terminar(Err(fallo)),
                (clave::ATENCION, ..) => Accion::Reintentar { tras_ms: 0 },
                (clave::ABORTADA, 0x10, _) => Accion::Terminar(Err(fallo)),
                (clave::ABORTADA, ..) => Accion::Reintentar { tras_ms: 10 },
                _ => Accion::Terminar(Err(fallo)),
            },
            _ => Accion::Terminar(Err(fallo)),
        }
    }

    /// La salud: por SMART si lleva un disco ATA adentro y, si no, por las
    /// páginas de registros. `Err` si no contestó nada útil.
    pub fn salud(&self, ej: &mut dyn Ejecutor) -> Result<Salud, FalloOrden> {
        if self.info.sabe(sabe::CRUDA_ATA) && let Some(s) = salud_ata(ej) {
            return Ok(s);
        }
        let lista = pedir(ej, "LOG SENSE", cdb::registros(registro::LISTA, 0, 252), 252)?;
        let fin = lista.len().min(4 + usize::from(be16(&lista, 2)));
        let hay = lista.get(4..fin).unwrap_or(&[]).to_vec();
        let mut s = Salud::default();
        for p in hay {
            let interesa = matches!(
                p,
                registro::ERRORES_ESCRITURA
                    | registro::ERRORES_LECTURA
                    | registro::TEMPERATURA
                    | registro::ARRANQUES
                    | registro::ESTADO_SOLIDO
                    | registro::REVISION
                    | registro::ALERTAS_CINTA
                    | registro::AVISOS
            );
            if interesa && let Ok(b) = pedir(ej, "LOG SENSE", cdb::registros(p, 0, 1024), 1024) {
                for (codigo, valor) in datos::parametros(&b, p) {
                    anotar_registro(&mut s, p, codigo, valor);
                }
            }
        }
        Ok(s)
    }
}

fn cdb_de(b: &[u8]) -> Option<Cdb> {
    let mut c = match b.len() {
        6 => Cdb::de::<6>(0),
        10 => Cdb::de::<10>(0),
        12 => Cdb::de::<12>(0),
        16 => Cdb::de::<16>(0),
        32 => Cdb::de::<32>(0),
        _ => return None,
    };
    for (d, &v) in b.iter().enumerate() {
        c = c.con(d, v);
    }
    Some(c)
}

fn terminar_cruda(c: &Cruda, r: &Resultado, s: Option<&Sentido>, movidos: u64) -> Result<Respuesta, FalloOrden> {
    let cruda = RespuestaCruda::Scsi { estado: r.estado, sentido: r.sentido.clone(), resto: r.resto };
    if let Cruda::Ata { .. } = c && let Some(registros) = s.and_then(|s| s.registros_ata) {
        let respuesta = RespuestaCruda::Ata(registros);
        // Estado ATA: bit 0 error, bit 5 falla del aparato.
        if registros.orden & 0x21 != 0 {
            let texto = format!("la orden ATA terminó con estado {:#04x} y error {:#04x}", registros.orden, registros.caracteristicas);
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, texto).con_respuesta(respuesta));
        }
        return Ok(Respuesta::Cruda { respuesta, movidos });
    }
    let recuperado = r.estado == estado::REVISAR && s.is_some_and(|s| s.clave == clave::RECUPERADO);
    if matches!(r.estado, estado::BIEN | estado::CONDICION_CUMPLIDA) || recuperado {
        return Ok(Respuesta::Cruda { respuesta: cruda, movidos });
    }
    Err(fallo_de("orden cruda", r))
}

/// SMART y las estadísticas de un disco ATA detrás de un traductor SAT.
fn salud_ata(ej: &mut dyn Ejecutor) -> Option<Salud> {
    use ata::smart::{PAGINAS_ESTADISTICAS, REGISTRO_ESTADISTICAS, registros_registro, registros_smart, suborden, veredicto};
    fn bloque(ej: &mut dyn Ejecutor, r: &RegistrosAta, extendida: bool) -> Option<Vec<u8>> {
        let mut b = vec![0u8; 512];
        let orden = cdb::ata16(r, ProtocoloAta::Pio, Direccion::DelAparato, extendida);
        let fin = ej.ejecutar(&orden, Traslado::Leer(&mut b), PLAZO_CORTO_MS).ok()?;
        // Con CK_COND una orden que salió bien también contesta REVISAR.
        let bien = match Sentido::leer(&fin.sentido) {
            Some(s) => s.registros_ata.is_some_and(|r| r.orden & 0x21 == 0) || s.clave <= clave::RECUPERADO,
            None => fin.estado == estado::BIEN,
        };
        (bien && fin.resto == 0).then_some(b)
    }
    let datos = bloque(ej, &registros_smart(suborden::DATOS), false)?;
    let umbrales = bloque(ej, &registros_smart(suborden::UMBRALES), false);
    let orden = cdb::ata16(&registros_smart(suborden::ESTADO), ProtocoloAta::SinDatos, Direccion::Ninguno, false);
    let estado = ej.ejecutar(&orden, Traslado::Ninguno, PLAZO_CORTO_MS).ok();
    let bien = estado.and_then(|r| Sentido::leer(&r.sentido)?.registros_ata).and_then(|r| veredicto(&r));
    let mut paginas: Vec<(u8, Vec<u8>)> = Vec::new();
    for p in PAGINAS_ESTADISTICAS {
        // Si no tiene la primera no tiene el registro.
        match bloque(ej, &registros_registro(REGISTRO_ESTADISTICAS, u16::from(p)), true) {
            Some(b) => paginas.push((p, b)),
            None if paginas.is_empty() => break,
            None => {}
        }
    }
    Some(ata::smart::salud(Some(&datos), umbrales.as_deref(), bien, |p| paginas.iter().find(|x| x.0 == p).map(|x| x.1.as_slice())))
}

fn anotar_registro(s: &mut Salud, pagina: u8, codigo: u16, valor: &[u8]) {
    let grados = |b: u8| (b != 0xff).then(|| i32::from(b) * 10);
    match (pagina, codigo) {
        (registro::TEMPERATURA, 0) => s.temperatura = grados(byte(valor, 1)),
        (registro::TEMPERATURA, 1) => s.temperatura_critica = grados(byte(valor, 1)),
        (registro::ARRANQUES, 4) => s.encendidos = Some(datos::numero(valor)),
        (registro::ESTADO_SOLIDO, 1) => s.desgaste = Some(byte(valor, 3)),
        (registro::REVISION, 0) => s.horas = Some(u64::from(crate::be32(valor, 0)) / 60),
        (registro::ERRORES_LECTURA | registro::ERRORES_ESCRITURA, 5) => {
            let destino = if pagina == registro::ERRORES_LECTURA { &mut s.bytes_leidos } else { &mut s.bytes_escritos };
            *destino = Some(u128::from(datos::numero(valor)));
        }
        (registro::ERRORES_LECTURA | registro::ERRORES_ESCRITURA, 6) => {
            s.errores_medio = Some(s.errores_medio.unwrap_or(0).saturating_add(datos::numero(valor)));
        }
        // El código adicional del aviso vigente; 0 es que no hay.
        (registro::AVISOS, 0) => {
            let (asc, ascq) = (byte(valor, 0), byte(valor, 1));
            s.bien = Some(asc != 0x5d);
            if asc != 0 {
                let que = crate::sentido::explicar(asc, ascq).unwrap_or("aviso sin descripción");
                s.avisos.push(format!("{} ({:02x}/{:02x})", que, asc, ascq));
            }
            if s.temperatura.is_none() {
                s.temperatura = grados(byte(valor, 2)).filter(|&t| t != 0);
            }
        }
        (registro::ALERTAS_CINTA, n) if byte(valor, 0) & 1 != 0 => s.avisos.push(format!("alerta de cinta (TapeAlert) número {}", n)),
        _ => {}
    }
}
