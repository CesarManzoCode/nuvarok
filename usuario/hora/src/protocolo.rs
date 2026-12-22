//! El protocolo del canal `hora` (peticiones de `CanalLlamar`).
//!
//! Petición: `orden` (u32), `valor` (u32) y el cuerpo de la orden. Respuesta:
//! `estado` (i32: 0 o `-Error`), `cantidad` (u32) y el cuerpo. Todo en little
//! endian.

use alloc::string::String;
use alloc::vec::Vec;

pub mod orden {
    /// Respuesta: `Estado`.
    pub const ESTADO: u32 = 1;
    /// Respuesta: `cantidad` × `InfoServidor`.
    pub const SERVIDORES: u32 = 2;
    /// `valor` = puerto en los 16 bits bajos y direcciones a usar (1 a 4) en
    /// los altos; cuerpo: el nombre o la dirección.
    pub const AGREGAR: u32 = 3;
    /// `valor` = puerto; cuerpo: el nombre con que se agregó.
    pub const QUITAR: u32 = 4;
    /// Consulta ya a todos y corrige con lo que conteste. Respuesta: `cantidad` =
    /// servidores que se van a consultar.
    pub const SINCRONIZAR: u32 = 5;
    /// Respuesta: `Politica`.
    pub const POLITICA: u32 = 6;
    /// Cuerpo: `Politica`.
    pub const FIJAR_POLITICA: u32 = 7;
    /// Con una manija de canal: otra conexión con el servicio.
    pub const CONECTAR: u32 = 8;
}

/// Si el reloj se toca.
pub mod modo {
    /// Se corrige el reloj (lo de un sistema normal).
    pub const DISCIPLINAR: u32 = 0;
    /// Se mide y se dice qué se haría, sin tocar el reloj.
    pub const OBSERVAR: u32 = 1;
}

/// Qué hacer con un segundo intercalar.
pub mod intercalar {
    /// Se absorbe corrigiendo la velocidad, sin que el reloj atrase de golpe.
    pub const REPARTIR: u32 = 0;
    /// El reloj salta un segundo.
    pub const SALTAR: u32 = 1;
    /// No se hace nada aparte: las mediciones siguientes lo corrigen.
    pub const IGNORAR: u32 = 2;
}

pub mod origen {
    pub const PREDETERMINADO: u32 = 1;
    pub const DHCP: u32 = 2;
    pub const USUARIO: u32 = 3;
}

/// `InfoServidor::papel`.
pub mod papel {
    pub const SIN_DATOS: u32 = 0;
    pub const FALSO: u32 = 1;
    pub const APARTADO: u32 = 2;
    pub const COMBINADO: u32 = 3;
    pub const ELEGIDO: u32 = 4;
}

/// `InfoServidor::rechazo`: por qué no se usó la última respuesta rechazada.
pub mod rechazo {
    pub const NINGUNO: u32 = 0;
    pub const FORMATO: u32 = 1;
    pub const ORIGEN: u32 = 2;
    pub const KOD: u32 = 3;
    pub const SIN_SINCRONIZAR: u32 = 4;
    pub const LEJANO: u32 = 5;
    pub const SIN_RESPUESTA: u32 = 6;
    pub const NO_SE_PUDO_ENVIAR: u32 = 7;
}

/// Lo decidido por el usuario; lo no decidido vale `Politica::default()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Politica {
    /// `modo::*`.
    pub modo: u32,
    /// Usar `pool.ntp.org`.
    pub predeterminados: bool,
    /// Usar los servidores que dé DHCP.
    pub dhcp: bool,
    /// `intercalar::*`.
    pub intercalar: u32,
    /// Desfase a partir del que la primera corrección salta.
    pub salto_ms: u32,
    /// Desfase a partir del que se salta aunque sea hacia atrás.
    pub enorme_s: u32,
    pub max_ajuste_ppb: u32,
    /// Guardar la hora en el RTC mientras esté sincronizada y al terminar.
    pub guardar_rtc: bool,
    /// Intervalo de consulta: 2^n segundos, entre estos dos exponentes.
    pub sondeo_minimo: u32,
    pub sondeo_maximo: u32,
}

impl Default for Politica {
    fn default() -> Politica {
        Politica {
            modo: modo::DISCIPLINAR,
            predeterminados: true,
            dhcp: true,
            intercalar: intercalar::REPARTIR,
            salto_ms: 128,
            enorme_s: 1000,
            max_ajuste_ppb: 500_000,
            guardar_rtc: true,
            sondeo_minimo: 6,
            sondeo_maximo: 10,
        }
    }
}

impl Politica {
    pub fn valida(&self) -> bool {
        self.modo <= modo::OBSERVAR
            && self.intercalar <= intercalar::IGNORAR
            && self.salto_ms > 0
            && self.enorme_s > 0
            && u64::from(self.enorme_s) * 1000 >= u64::from(self.salto_ms)
            && self.max_ajuste_ppb <= 500_000
            && (4..=17).contains(&self.sondeo_minimo)
            && (self.sondeo_minimo..=17).contains(&self.sondeo_maximo)
    }

    pub fn escribir(&self, s: &mut Escritor) {
        for v in [
            self.modo,
            u32::from(self.predeterminados),
            u32::from(self.dhcp),
            self.intercalar,
            self.salto_ms,
            self.enorme_s,
            self.max_ajuste_ppb,
            self.sondeo_minimo,
            self.sondeo_maximo,
            u32::from(self.guardar_rtc),
        ] {
            s.u32(v);
        }
    }

    pub fn leer(l: &mut Lector) -> Option<Politica> {
        Some(Politica {
            modo: l.u32()?,
            predeterminados: l.u32()? != 0,
            dhcp: l.u32()? != 0,
            intercalar: l.u32()?,
            salto_ms: l.u32()?,
            enorme_s: l.u32()?,
            max_ajuste_ppb: l.u32()?,
            sondeo_minimo: l.u32()?,
            sondeo_maximo: l.u32()?,
            guardar_rtc: l.u32()? != 0,
        })
    }
}

/// Cómo va la sincronización.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Estado {
    pub sincronizado: bool,
    /// Hay recurso de reloj: sin él no se puede corregir.
    pub puede_corregir: bool,
    pub escucha_energia: bool,
    pub escucha_red: bool,
    /// La hora se está guardando en el RTC: la política lo pide, hay reloj
    /// sincronizado que se disciplina y el último intento no falló.
    pub guarda_rtc: bool,
    /// Estrato propio (el del elegido más uno); 0 sin sincronizar.
    pub estrato: u32,
    /// `intercalar` pendiente: 0, 1 se agrega un segundo, 2 se quita.
    pub intercalar_pendiente: u32,
    /// Último desfase combinado que se midió (positivo: el reloj iba atrasado).
    pub desfase_ns: i64,
    pub variacion_ns: i64,
    pub distancia_ns: i64,
    pub deriva_ppb: i64,
    /// Corrección de velocidad puesta ahora (0 en modo de observación).
    pub ajuste_ppb: i64,
    /// Mediciones combinadas desde que arrancó.
    pub actualizaciones: u64,
    pub saltos: u64,
    pub ultimo_salto_ns: i64,
    /// Selecciones sin mayoría que se pusiera de acuerdo.
    pub sin_mayoria: u64,
    pub reanudaciones: u64,
    pub avisos_de_red: u64,
    /// Lo último que el servicio tuvo que decir (un salto enorme, un fallo).
    pub aviso: String,
}

impl Estado {
    pub fn escribir(&self, s: &mut Escritor) {
        let banderas = u32::from(self.sincronizado)
            | u32::from(self.puede_corregir) << 1
            | u32::from(self.escucha_energia) << 2
            | u32::from(self.escucha_red) << 3
            | u32::from(self.guarda_rtc) << 4;
        s.u32(banderas);
        s.u32(self.estrato);
        s.u32(self.intercalar_pendiente);
        for v in [self.desfase_ns, self.variacion_ns, self.distancia_ns, self.deriva_ppb, self.ajuste_ppb, self.ultimo_salto_ns] {
            s.i64(v);
        }
        for v in [self.actualizaciones, self.saltos, self.sin_mayoria, self.reanudaciones, self.avisos_de_red] {
            s.u64(v);
        }
        s.texto(&self.aviso);
    }

    pub fn leer(l: &mut Lector) -> Option<Estado> {
        let banderas = l.u32()?;
        Some(Estado {
            sincronizado: banderas & 1 != 0,
            puede_corregir: banderas & 2 != 0,
            escucha_energia: banderas & 4 != 0,
            escucha_red: banderas & 8 != 0,
            guarda_rtc: banderas & 16 != 0,
            estrato: l.u32()?,
            intercalar_pendiente: l.u32()?,
            desfase_ns: l.i64()?,
            variacion_ns: l.i64()?,
            distancia_ns: l.i64()?,
            deriva_ppb: l.i64()?,
            ajuste_ppb: l.i64()?,
            ultimo_salto_ns: l.i64()?,
            actualizaciones: l.u64()?,
            saltos: l.u64()?,
            sin_mayoria: l.u64()?,
            reanudaciones: l.u64()?,
            avisos_de_red: l.u64()?,
            aviso: l.texto()?,
        })
    }
}

/// Un servidor (una dirección) y sus medidas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoServidor {
    /// El nombre o la dirección con que se agregó.
    pub nombre: String,
    /// La dirección y el puerto que se consultan (vacío si no se resolvió).
    pub direccion: String,
    /// `origen::*`.
    pub origen: u32,
    /// `papel::*`.
    pub papel: u32,
    /// `rechazo::*`.
    pub rechazo: u32,
    pub estrato: u32,
    /// Registro de alcance: un bit por consulta, el más bajo la última.
    pub alcance: u32,
    pub intervalo_s: u32,
    /// Ya no se le consulta porque lo pidió (KoD `DENY` o `RSTR`).
    pub descartado: bool,
    /// Código del último KoD.
    pub kod: [u8; 4],
    pub enviados: u64,
    pub aceptados: u64,
    pub rechazados: u64,
    /// Contra el reloj de ahora.
    pub desfase_ns: i64,
    pub retardo_ns: i64,
    pub dispersion_ns: i64,
    pub variacion_ns: i64,
}

impl InfoServidor {
    pub fn escribir(&self, s: &mut Escritor) {
        s.texto(&self.nombre);
        s.texto(&self.direccion);
        for v in [self.origen, self.papel, self.rechazo, self.estrato, self.alcance, self.intervalo_s, u32::from(self.descartado)] {
            s.u32(v);
        }
        s.u32(u32::from_le_bytes(self.kod));
        for v in [self.enviados, self.aceptados, self.rechazados] {
            s.u64(v);
        }
        for v in [self.desfase_ns, self.retardo_ns, self.dispersion_ns, self.variacion_ns] {
            s.i64(v);
        }
    }

    pub fn leer(l: &mut Lector) -> Option<InfoServidor> {
        Some(InfoServidor {
            nombre: l.texto()?,
            direccion: l.texto()?,
            origen: l.u32()?,
            papel: l.u32()?,
            rechazo: l.u32()?,
            estrato: l.u32()?,
            alcance: l.u32()?,
            intervalo_s: l.u32()?,
            descartado: l.u32()? != 0,
            kod: l.u32()?.to_le_bytes(),
            enviados: l.u64()?,
            aceptados: l.u64()?,
            rechazados: l.u64()?,
            desfase_ns: l.i64()?,
            retardo_ns: l.i64()?,
            dispersion_ns: l.i64()?,
            variacion_ns: l.i64()?,
        })
    }
}

#[derive(Default)]
pub struct Escritor {
    pub bytes: Vec<u8>,
}

impl Escritor {
    pub fn u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.u64(v as u64);
    }

    /// Largo (u32) y bytes.
    pub fn texto(&mut self, v: &str) {
        self.u32(v.len() as u32);
        self.bytes.extend_from_slice(v.as_bytes());
    }
}

pub struct Lector<'a>(pub &'a [u8]);

impl Lector<'_> {
    fn tomar(&mut self, n: usize) -> Option<&[u8]> {
        let (a, resto) = self.0.split_at_checked(n)?;
        self.0 = resto;
        Some(a)
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.tomar(4)?.try_into().ok()?))
    }

    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.tomar(8)?.try_into().ok()?))
    }

    pub fn i64(&mut self) -> Option<i64> {
        self.u64().map(|v| v as i64)
    }

    pub fn texto(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        Some(String::from_utf8_lossy(self.tomar(n)?).into_owned())
    }
}
