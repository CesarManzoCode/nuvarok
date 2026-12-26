//! El canal y lo que se hace con él. La memoria de video la pone quien llama.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Memoria, Recurso};
use controlador::buses::vmbus::CanalVmbus;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion, Suceso};
use controlador::{Avisos, Causa, Fallo, espera};
use video_marco::{Bloque, Chip, Imagen, Mapeada, Sombra, bytes_de, conector_virtual, de_sistema, modos_virtuales};

use crate::synthvid::{self as sv, Resoluciones};

/// El aviso de que llegó algo por el canal.
const AVISO_CANAL: u32 = 1;
const ANILLO: usize = 256 * 1024;
const PLAZO_US: u64 = 10_000_000;

/// La memoria de video y dónde está para el anfitrión.
pub struct MemoriaDeVideo {
    pub memoria: Memoria,
    /// Dirección física del huésped.
    pub fisica: u64,
    pub largo: usize,
}

/// Ningún recurso de los que entrega el servicio dice una dirección física en
/// la que poner la memoria de video, y el canal no la puede dar.
pub fn memoria_de_video(_recursos: &[(String, Recurso)]) -> Result<MemoriaDeVideo, Fallo> {
    Err(Fallo::nuevo(
        Causa::NoSoportado,
        "Hyper-V: hay que decirle al anfitrión la dirección física de la memoria de video y la base no da ninguna (ni del canal VMBus ni de memoria del sistema); queda la imagen del firmware",
    ))
}

pub struct Sintetico {
    canal: Box<dyn CanalVmbus>,
    avisos: Avisos,
    video: MemoriaDeVideo,
    mapa: Mapeada,
    version: u32,
    resoluciones: Option<Resoluciones>,
    /// El anfitrión pide que se le diga qué cambió.
    quiere_sucio: bool,
    modo: Option<(u32, u32)>,
    sombra: Sombra,
    transaccion: u64,
}

impl Sintetico {
    pub fn nuevo(canal: Box<dyn CanalVmbus>, video: MemoriaDeVideo, avisos: &Avisos) -> Result<Sintetico, Fallo> {
        let avisos = avisos.duplicar()?;
        let mapa = Mapeada::nueva(&video.memoria, 0, video.largo)?;
        let mut s = Sintetico {
            canal,
            avisos,
            video,
            mapa,
            version: 0,
            resoluciones: None,
            quiere_sucio: true,
            modo: None,
            sombra: Sombra::default(),
            transaccion: 0,
        };
        s.conectar()?;
        Ok(s)
    }

    fn mandar(&mut self, mensaje: &[u8]) -> Result<(), Fallo> {
        self.transaccion += 1;
        self.canal.enviar(self.transaccion, mensaje, false)
    }

    /// Manda y espera el mensaje de tipo `espera_tipo`, atendiendo lo demás.
    fn preguntar(&mut self, mensaje: &[u8], espera_tipo: u32) -> Result<Vec<u8>, Fallo> {
        self.mandar(mensaje)?;
        let mut vuelta = None;
        let mut fallo = None;
        let llego = espera::hasta(PLAZO_US, || match self.recibir(Some(espera_tipo)) {
            Ok(r) => {
                vuelta = r;
                vuelta.is_some()
            }
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        match (vuelta, fallo) {
            (_, Some(f)) => Err(f),
            (Some(v), None) if llego => Ok(v),
            _ => Err(Fallo::plazo("el video de Hyper-V")),
        }
    }

    /// Lee lo que haya; devuelve el cuerpo del tipo buscado.
    fn recibir(&mut self, buscado: Option<u32>) -> Result<Option<Vec<u8>>, Fallo> {
        while let Some(p) = self.canal.recibir()? {
            let Some((tipo, cuerpo)) = sv::abrir(&p.datos) else { continue };
            if Some(tipo) == buscado {
                return Ok(Some(cuerpo.to_vec()));
            }
            if tipo == sv::CAMBIO_DE_NECESIDADES {
                self.quiere_sucio = cuerpo.first().is_some_and(|&b| b != 0);
                // Al volver a abrirse la consola reaparece un puntero de más.
                self.esconder_puntero()?;
            }
        }
        Ok(None)
    }

    fn esconder_puntero(&mut self) -> Result<(), Fallo> {
        self.mandar(&sv::posicion_puntero(0, 0))?;
        self.mandar(&sv::forma_puntero(1, 1, (0, 0), &[0, 1, 1, 1]))
    }

    fn conectar(&mut self) -> Result<(), Fallo> {
        self.canal.abrir(ANILLO, ANILLO, &[], &self.avisos, AVISO_CANAL)?;
        self.version = 0;
        for version in [sv::VERSION_WIN10, sv::VERSION_WIN8] {
            let r = self.preguntar(&sv::armar(sv::PEDIR_VERSION, &version.to_le_bytes()), sv::RESPUESTA_VERSION)?;
            if r.get(4).is_some_and(|&aceptada| aceptada != 0) {
                self.version = version;
                break;
            }
        }
        if self.version == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, "Hyper-V no acepta las versiones 3.5 ni 3.2 del video sintético"));
        }
        if self.version == sv::VERSION_WIN10 {
            let r = self.preguntar(&sv::armar(sv::PEDIR_RESOLUCIONES, &[sv::RESOLUCIONES_MAXIMAS]), sv::RESPUESTA_RESOLUCIONES)?;
            self.resoluciones = sv::resoluciones(&r);
        }
        let mut lugar = alloc::vec![0u8; 17];
        lugar[..8].copy_from_slice(&self.video.fisica.to_le_bytes());
        lugar[8] = 1;
        lugar[9..].copy_from_slice(&self.video.fisica.to_le_bytes());
        let r = self.preguntar(&sv::armar(sv::LUGAR_VRAM, &lugar), sv::LUGAR_VRAM_HECHO)?;
        if r.get(..8) != Some(&self.video.fisica.to_le_bytes()[..]) {
            return Err(Fallo::protocolo("Hyper-V no tomó la dirección de la memoria de video"));
        }
        self.esconder_puntero()
    }

    fn copiar(&mut self, imagen: &Imagen) -> Result<(), Fallo> {
        let Some((ancho, alto)) = self.modo else { return Ok(()) };
        let (linea, mapa) = (ancho as usize * 4, &self.mapa);
        let cambio = self.sombra.cambios(imagen, ancho, alto, |y, puntos| mapa.escribir(y as usize * linea, bytes_de(puntos)));
        match cambio {
            Some(c) if self.quiere_sucio => self.mandar(&sv::sucio(c.x, c.y, c.ancho, c.alto)),
            _ => Ok(()),
        }
    }

    fn maximo(&self) -> (u32, u32) {
        match &self.resoluciones {
            Some(r) => r.todas.iter().fold((0, 0), |m, t| (m.0.max(t.0), m.1.max(t.1))),
            // Lo que admite la versión 3.2.
            None => (1600, 1200),
        }
    }

    fn exigir(conector: u32) -> Result<(), Fallo> {
        if conector == 0 { Ok(()) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }
}

impl Chip for Sintetico {
    fn nombre(&self) -> String {
        String::from("Video sintético de Hyper-V")
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!("versión {:#x}; {} bytes de video en {:#x}; modo {:?}\n", self.version, self.video.largo, self.video.fisica, self.modo));
    }

    fn cursor_maximo(&self) -> Option<(u32, u32)> {
        // El anfitrión dibuja el suyo encima; se dibuja en la imagen.
        None
    }

    fn memoria_propia(&self) -> bool {
        false
    }

    fn reservar(&mut self, _forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        de_sistema(bytes)
    }

    fn soltar(&mut self, _bloque: &Bloque) {}

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![conector_virtual(0, true)])
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        Sintetico::exigir(conector)?;
        match &self.resoluciones {
            Some(r) => Ok(r.edid.to_vec()),
            None => Err(Fallo::no_soportado("esta versión del video de Hyper-V no da EDID")),
        }
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Sintetico::exigir(conector)?;
        let preferido = self.resoluciones.as_ref().map(|r| r.preferida);
        Ok(Some(modos_virtuales(self.maximo(), self.video.largo as u64, preferido)))
    }

    fn firmware(&self) -> Vec<Encendida> {
        Vec::new()
    }

    fn comprobar(&self, conector: u32, modo: &Modo, _imagen: &Imagen) -> Result<(), Fallo> {
        Sintetico::exigir(conector)?;
        let (w, h) = self.maximo();
        if modo.ancho == 0 || modo.alto == 0 || modo.ancho > w || modo.alto > h || u64::from(modo.ancho) * u64::from(modo.alto) * 4 > self.video.largo as u64 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{}×{} pasa de {}×{} o de la memoria de video", modo.ancho, modo.alto, w, h)));
        }
        Ok(())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        self.mandar(&sv::situacion(true, modo.ancho, modo.alto, modo.ancho * 4))?;
        self.modo = Some((modo.ancho, modo.alto));
        self.sombra.olvidar();
        self.copiar(imagen)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        Sintetico::exigir(conector)?;
        self.copiar(imagen)
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        Sintetico::exigir(conector)?;
        let Some((ancho, alto)) = self.modo.take() else { return Ok(()) };
        self.mandar(&sv::situacion(false, ancho, alto, ancho * 4))
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, _conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        self.copiar(imagen)
    }

    fn atender(&mut self, numero: u32, _paquete: &biblioteca::interfaz::Paquete) -> Vec<Suceso> {
        if numero == AVISO_CANAL {
            // Un fallo del canal vuelve a salir en el próximo envío.
            let _ = self.recibir(None);
        }
        Vec::new()
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        self.modo = None;
        if self.canal.retirado() {
            return Vec::new();
        }
        self.canal.cerrar().err().into_iter().collect()
    }

    fn ausente(&self) -> bool {
        self.canal.retirado()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El canal de antes de dormir ya no vale.
        let _ = self.canal.cerrar();
        self.conectar()?;
        self.modo = None;
        self.sombra.olvidar();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("el canal de video se abrió de nuevo")] })
    }
}
