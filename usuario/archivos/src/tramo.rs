//! Un aparato de bloques que es un tramo de un disco, USB o interno. Es dueño
//! de su propia conexión con el servicio que lo atiende, para vivir tanto como
//! el montaje.

use alloc::format;
use alloc::string::String;

use biblioteca::tiempo::Duracion;
use biblioteca::{Canal, Error, eprintln};
use comun::bloques::{AparatoBloques, ErrorBloques};
use usb::{EventoUsb, Suscripcion, mascara, tipo_evento};

use crate::discos::{Bloques, Disco, Discos, Origen, Tramo};

/// Una orden a una USB lenta puede tardar más de 10 s, y delante puede haber una
/// de cada conexión (E-306).
const ESPERA_S: u64 = 120;

pub(crate) struct TramoDisco {
    discos: Discos,
    disco: Disco,
    primero: u64,
    cantidad: u64,
    solo_lectura: bool,
    /// Dice si el disco USB se desconectó: su número puede pasar a otro.
    avisos: Option<Suscripcion>,
    /// Lo mismo de un disco óptico: lo pueden sacar en cualquier momento.
    cambios: Option<Canal>,
    perdido: bool,
    /// La otra conexión del mismo montaje es la que dice en pantalla que el
    /// disco se desconectó.
    callado: bool,
}

impl TramoDisco {
    /// `canal` es un canal con el servicio del disco que llegó de quien monta:
    /// se usa solo para pedir la conexión propia. El error dice completo por
    /// qué no.
    pub(crate) fn abrir(
        canal: Canal,
        origen: Origen,
        tamano_bloque: u32,
        primero: u64,
        cantidad: u64,
        solo_lectura: bool,
    ) -> Result<TramoDisco, String> {
        let propia = |e: Error| format!("abrir una conexión propia para el disco {}: {:?}", origen, e);
        let espera = Duracion::desde_s(ESPERA_S);
        let mut discos = Discos::default();
        let mut avisos = None;
        match origen {
            Origen::Usb(_) => {
                let mut c = usb::Cliente::nuevo(canal).conectar().map_err(propia)?;
                c.espera = espera;
                avisos = Some(c.suscribir(mascara::CONEXION).map_err(propia)?);
                discos.usb = Some(c);
            }
            Origen::Interno(_) => {
                let mut c = disco::Cliente::nuevo(canal).conectar(solo_lectura).map_err(propia)?;
                c.espera = espera;
                discos.internos = Some(c);
            }
        }
        let mut lista = discos.listar();
        let opticas = discos.opticas().unwrap_or_default();
        let cambios = match &discos.internos {
            Some(c) if opticas.iter().any(|d| d.origen == origen) => Some(c.suscribir().map_err(propia)?),
            _ => None,
        };
        lista.discos.extend(opticas);
        let d = lista
            .discos
            .into_iter()
            .find(|d| d.origen == origen)
            .ok_or_else(|| format!("no hay un disco {} listo {}", origen, lista.fallos.join("; ")))?;
        if d.tamano_bloque != tamano_bloque {
            return Err(format!("el disco {} tiene bloques de {} bytes, no de {}", origen, d.tamano_bloque, tamano_bloque));
        }
        if cantidad == 0 || primero.checked_add(cantidad).is_none_or(|fin| fin > d.bloques) {
            return Err(format!("{} bloques desde el {} no caben en el disco {}, que tiene {}", cantidad, primero, origen, d.bloques));
        }
        Ok(TramoDisco { discos, disco: d, primero, cantidad, solo_lectura, avisos, cambios, perdido: false, callado: false })
    }

    /// El mismo tramo por otra conexión, para usarlo desde otro hilo.
    pub(crate) fn otra_conexion(&self) -> Result<TramoDisco, String> {
        let origen = self.disco.origen;
        let canal = self
            .discos
            .conectar_canal(origen)
            .map_err(|e| format!("abrir otra conexión para el disco {}: {:?}", origen, e))?;
        let otra = TramoDisco::abrir(canal, origen, self.disco.tamano_bloque, self.primero, self.cantidad, self.solo_lectura)?;
        Ok(TramoDisco { callado: true, ..otra })
    }

    /// Lo que dice el origen del montaje.
    pub(crate) fn texto(&self) -> String {
        format!(
            "disco {} «{}», {} bloques de {} bytes desde el {}",
            self.disco.origen, self.disco.nombre, self.cantidad, self.disco.tamano_bloque, self.primero
        )
    }

    pub(crate) fn tramo(&self) -> Tramo {
        Tramo { origen: self.disco.origen, primero: self.primero, cantidad: self.cantidad }
    }

    /// Falla si el disco ya no es el que se montó.
    fn sigue(&mut self) -> Result<(), ErrorBloques> {
        while let Some(m) = self.avisos.as_ref().and_then(|s| s.canal().leer().ok()) {
            let Ok(e) = usb::leer::<EventoUsb>(&m.datos) else { continue };
            let se_fue = match e.tipo {
                tipo_evento::DESCONEXION => Origen::Usb(e.dispositivo) == self.disco.origen,
                tipo_evento::RESINCRONIZADO => !self.discos.listar().discos.contains(&self.disco),
                _ => false,
            };
            if se_fue && !self.perdido {
                self.perdido = true;
                if !self.callado {
                    eprintln!("archivos: el disco {} «{}» se desconectó", self.disco.origen, self.disco.nombre);
                }
            }
        }
        let mut algo = false;
        while self.cambios.as_ref().is_some_and(|c| c.leer().is_ok()) {
            algo = true;
        }
        if algo && !self.perdido && self.discos.opticas().is_ok_and(|v| !v.contains(&self.disco)) {
            self.perdido = true;
            if !self.callado {
                eprintln!("archivos: sacaron el disco de la unidad {} «{}»", self.disco.origen, self.disco.nombre);
            }
        }
        if self.perdido { Err(ErrorBloques::Aparato(Error::NoEncontrado as u64)) } else { Ok(()) }
    }

    fn pedir<R>(&mut self, que: &str, f: impl FnOnce(&mut Bloques<'_>) -> Result<R, ErrorBloques>) -> Result<R, ErrorBloques> {
        self.sigue()?;
        let mut b = self.discos.bloques(&self.disco, self.primero, self.cantidad, self.solo_lectura);
        let r = f(&mut b);
        if let (Err(_), Some((_, texto))) = (&r, b.ultimo_error()) {
            eprintln!("archivos: disco {}: {}: {}", self.disco.origen, que, texto);
        }
        r
    }
}

impl AparatoBloques for TramoDisco {
    fn tamano_bloque(&self) -> usize {
        self.disco.tamano_bloque as usize
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        self.pedir("leer", |b| b.leer(bloque, destino))
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.pedir("escribir", |b| b.escribir(bloque, origen))
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.pedir("vaciar", |b| b.vaciar())
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    /// El disco y dónde empieza el tramo (las de `disco` no usan el byte alto).
    fn identidad(&self) -> Option<u64> {
        let (clase, numero) = self.disco.origen.numeros();
        Some((0xA4 + u64::from(clase)) << 56 | u64::from(numero & 0xFFFF) << 40 | self.primero & 0xFF_FFFF_FFFF)
    }
}
