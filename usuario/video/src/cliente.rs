//! El cliente del servicio `video`.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::mem::size_of;

use administrador::{Plano, bytes_de, leer, texto};
use biblioteca as nv;
use nv::canal::{Adjunto, Mensaje};
use nv::interfaz::{Instante, mapeo, resultado};
use nv::manija::Manija;
use nv::tiempo::Duracion;
use nv::{Canal, Error, Memoria};

use crate::dibujo::Cuadro;
use crate::interfaz::{AudioMonitor, Modo};
use crate::protocolo::*;

mod varias;

pub use varias::{Medidas, Puente};

/// Un error del servicio: el del núcleo y la causa completa.
#[derive(Debug)]
pub struct ErrorVideo {
    pub error: Error,
    pub texto: String,
}

impl fmt::Display for ErrorVideo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.texto.is_empty() {
            write!(f, "{:?} ({})", self.error, self.error.nombre())
        } else {
            write!(f, "{} [{:?} ({})]", self.texto, self.error, self.error.nombre())
        }
    }
}

impl From<Error> for ErrorVideo {
    fn from(error: Error) -> ErrorVideo {
        ErrorVideo { error, texto: String::new() }
    }
}

pub type Res<T> = Result<T, ErrorVideo>;

/// Una superficie o un búfer creado en el servicio, mapeado en este proceso.
/// Se destruye con `Cliente::destruir` (o al cerrarse la conexión).
pub struct Superficie {
    pub datos: SuperficieRed,
    memoria: Memoria,
    mapa: usize,
    mapeado: usize,
}

impl Superficie {
    pub fn id(&self) -> u32 {
        self.datos.id
    }

    /// La memoria, para compartirla con otro proceso.
    pub fn memoria(&self) -> &Memoria {
        &self.memoria
    }

    fn en(&self, desplazamiento: usize, largo: usize) -> *mut u8 {
        assert!(
            desplazamiento.checked_add(largo).is_some_and(|f| f <= self.datos.bytes as usize),
            "video: {} bytes en {:#x} fuera de una superficie de {:#x}",
            largo,
            desplazamiento,
            self.datos.bytes
        );
        (self.mapa + self.datos.desplazamiento as usize + desplazamiento) as *mut u8
    }

    /// Escribe el píxel (`x`, `y`) de una superficie de 32 bits.
    pub fn poner(&self, x: u32, y: u32, valor: u32) {
        let d = y as usize * self.datos.paso as usize + x as usize * 4;
        // SEGURIDAD: `en` comprueba los límites; la dirección está alineada a 4.
        unsafe { core::ptr::write_volatile(self.en(d, 4) as *mut u32, valor) };
    }

    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        let d = y as usize * self.datos.paso as usize + x as usize * 4;
        self.palabra(d)
    }

    /// La palabra de 32 bits en `desplazamiento` (múltiplo de 4).
    pub fn palabra(&self, desplazamiento: usize) -> u32 {
        // SEGURIDAD: igual que en `poner`.
        unsafe { core::ptr::read_volatile(self.en(desplazamiento, 4) as *const u32) }
    }

    /// Rellena un rectángulo (recortado) con un valor de píxel.
    pub fn rellenar(&self, r: Rectangulo, valor: u32) {
        let x_fin = r.x.saturating_add(r.ancho).min(self.datos.ancho);
        let y_fin = r.y.saturating_add(r.alto).min(self.datos.alto);
        for y in r.y..y_fin {
            for x in r.x..x_fin {
                self.poner(x, y, valor);
            }
        }
    }

    /// Copia con el procesador una zona (recortada) a la misma de otra
    /// superficie de 32 bits por píxel.
    pub fn copiar_a(&self, destino: &Superficie, zona: Rectangulo) {
        let ancho = self.datos.ancho.min(destino.datos.ancho);
        let alto = self.datos.alto.min(destino.datos.alto);
        let x_fin = zona.x.saturating_add(zona.ancho).min(ancho);
        let y_fin = zona.y.saturating_add(zona.alto).min(alto);
        if zona.x >= x_fin {
            return;
        }
        let (x, largo) = (zona.x as usize * 4, (x_fin - zona.x) as usize * 4);
        for y in zona.y as usize..y_fin as usize {
            let de = self.en(y * self.datos.paso as usize + x, largo);
            let a = destino.en(y * destino.datos.paso as usize + x, largo);
            // SEGURIDAD: `en` comprueba los dos rangos, y son memorias distintas.
            unsafe { core::ptr::copy_nonoverlapping(de, a, largo) };
        }
        // SEGURIDAD: solo ordena escrituras.
        unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)) };
    }

    /// Copia `bytes` al búfer desde `desplazamiento` (programas y datos).
    pub fn escribir(&self, desplazamiento: usize, bytes: &[u8]) {
        // SEGURIDAD: `en` comprueba el rango; `bytes` no está en la superficie.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.en(desplazamiento, bytes.len()), bytes.len()) };
        // SEGURIDAD: solo ordena escrituras (la memoria de video combina escrituras).
        unsafe { core::arch::asm!("sfence", options(nostack, preserves_flags)) };
    }
}

impl Drop for Superficie {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de este valor y nada lo sobrevive.
        let _ = unsafe { nv::memoria::desmapear(self.mapa, self.mapeado) };
    }
}

/// Un conector.
pub struct Conector {
    pub datos: ConectorRed,
}

impl Conector {
    pub fn nombre(&self) -> &str {
        texto(&self.datos.nombre)
    }
}

/// La salida con audio.
pub struct Audio {
    pub datos: AudioRed,
    pub eld: Vec<u8>,
    pub monitor: AudioMonitor,
}

/// Una suscripción a eventos.
pub struct Suscripcion {
    canal: Canal,
}

impl Suscripcion {
    /// El siguiente evento de los que no son de `evento::DE_PANTALLA`.
    pub fn esperar(&self, plazo: Instante) -> Result<EventoVideo, Error> {
        leer::<EventoVideo>(&self.canal.esperar_mensaje(plazo)?.datos)
    }

    /// El siguiente, con todos sus datos si es de `evento::DE_PANTALLA`; en los
    /// demás, `grafica` y `conector` son `u32::MAX` y `dato` es su `b`.
    pub fn esperar_todo(&self, plazo: Instante) -> Result<varias::EventoPantalla, Error> {
        varias::evento(&self.canal.esperar_mensaje(plazo)?.datos)
    }

    /// Para esperarla en un puerto junto a otras cosas.
    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

struct Contestado {
    respuesta: Respuesta,
    texto: String,
    datos: Vec<u8>,
    mensaje: Mensaje,
}

pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: Duracion,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: Duracion::desde_s(20) }
    }

    pub fn en_canal(self) -> Canal {
        self.canal
    }

    fn llamar(&self, operacion: u32, id: u32, a: u64, b: u64, cuerpo: &[u8], adjunta: Option<&Manija>) -> Res<Contestado> {
        self.llamar_en(self.espera, operacion, id, a, b, cuerpo, adjunta)
    }

    #[allow(clippy::too_many_arguments)]
    fn llamar_en(
        &self,
        espera: Duracion,
        operacion: u32,
        id: u32,
        a: u64,
        b: u64,
        cuerpo: &[u8],
        adjunta: Option<&Manija>,
    ) -> Res<Contestado> {
        let peticion = Peticion { operacion, id, a, b };
        let mut bytes = Vec::with_capacity(size_of::<Peticion>() + cuerpo.len());
        bytes.extend_from_slice(bytes_de(&peticion));
        bytes.extend_from_slice(cuerpo);
        let plazo = nv::tiempo::plazo_en(espera);
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(&bytes, &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar(&bytes, plazo)?,
        };
        let respuesta = leer::<Respuesta>(&mensaje.datos)?;
        let resto = &mensaje.datos[size_of::<Respuesta>()..];
        let largo = (respuesta.texto_largo as usize).min(resto.len());
        let texto = String::from_utf8_lossy(&resto[..largo]).into_owned();
        if respuesta.estado != 0 {
            let error = match resultado(i64::from(respuesta.estado)) {
                Err(e) => e,
                Ok(_) => Error::FormatoInvalido,
            };
            return Err(ErrorVideo { error, texto });
        }
        let datos = resto[largo..].to_vec();
        Ok(Contestado { respuesta, texto, datos, mensaje })
    }

    fn simple(&self, operacion: u32, id: u32, a: u64, b: u64) -> Res<Respuesta> {
        Ok(self.llamar(operacion, id, a, b, &[], None)?.respuesta)
    }

    fn lista<T: Plano>(c: &Contestado) -> Res<Vec<T>> {
        let mut lista = Vec::new();
        for k in 0..c.respuesta.cantidad as usize {
            lista.push(leer::<T>(c.datos.get(k * size_of::<T>()..).unwrap_or(&[]))?);
        }
        Ok(lista)
    }

    pub fn informe(&self) -> Res<String> {
        let mut completo = String::new();
        loop {
            let c = self.llamar(operacion::INFORME, 0, completo.len() as u64, 0, &[], None)?;
            if c.texto.is_empty() {
                break;
            }
            completo.push_str(&c.texto);
            if completo.len() >= c.respuesta.total as usize {
                break;
            }
        }
        Ok(completo)
    }

    pub fn conectores(&self) -> Res<Vec<Conector>> {
        let c = self.llamar(operacion::CONECTORES, 0, 0, 0, &[], None)?;
        Ok(Self::lista::<ConectorRed>(&c)?.into_iter().map(|datos| Conector { datos }).collect())
    }

    pub fn edid(&self, conector: u32) -> Res<Vec<u8>> {
        Ok(self.llamar(operacion::EDID, conector, 0, 0, &[], None)?.datos)
    }

    pub fn modos(&self, conector: u32) -> Res<Vec<Modo>> {
        let c = self.llamar(operacion::MODOS, conector, 0, 0, &[], None)?;
        Ok(Self::lista::<ModoRed>(&c)?.iter().map(Modo::from).collect())
    }

    pub fn estado(&self) -> Res<EstadoRed> {
        let c = self.llamar(operacion::ESTADO, 0, 0, 0, &[], None)?;
        Ok(leer::<EstadoRed>(&c.datos)?)
    }

    pub fn tomar(&self) -> Res<()> {
        self.simple(operacion::TOMAR, 0, 0, 0).map(|_| ())
    }

    pub fn soltar(&self) -> Res<()> {
        self.simple(operacion::SOLTAR, 0, 0, 0).map(|_| ())
    }

    /// Fija un modo en un conector mostrando `superficie` (`None`: una negra
    /// nueva). Devuelve la superficie visible.
    pub fn fijar_modo(&self, conector: u32, modo: &Modo, superficie: Option<u32>) -> Res<u32> {
        let cuerpo = CuerpoModo { modo: ModoRed::from(modo), superficie: superficie.unwrap_or(0), _relleno: 0 };
        let c = self.llamar(operacion::FIJAR_MODO, conector, 0, 0, bytes_de(&cuerpo), None)?;
        Ok(c.respuesta.valor as u32)
    }

    fn recibir_superficie(&self, c: Contestado) -> Res<Superficie> {
        let datos = leer::<SuperficieRed>(&c.datos)?;
        let recibida = c.mensaje.manijas.into_iter().next().ok_or_else(|| ErrorVideo {
            error: Error::FormatoInvalido,
            texto: String::from("la respuesta no trae la memoria de la superficie"),
        })?;
        let memoria = Memoria::desde_manija(recibida.manija);
        let mapeado = (datos.desplazamiento + datos.bytes) as usize;
        let mapa = nv::memoria::mapear(&memoria, 0, mapeado, mapeo::LEER | mapeo::ESCRIBIR)
            .map_err(|e| ErrorVideo { error: e, texto: String::from("EspacioMapear de la superficie") })?;
        Ok(Superficie { datos, memoria, mapa, mapeado })
    }

    /// Una superficie en memoria de video (se puede mostrar) o, si `sistema`,
    /// en memoria del sistema (para copias y dibujo).
    pub fn crear_superficie(&self, ancho: u32, alto: u32, formato: u32, sistema: bool) -> Res<Superficie> {
        self.crear_superficie_con(0, ancho, alto, formato, sistema)
    }

    fn crear_superficie_con(&self, id: u32, ancho: u32, alto: u32, formato: u32, sistema: bool) -> Res<Superficie> {
        let cuerpo = CuerpoSuperficie { ancho, alto, formato, sistema: u32::from(sistema) };
        let c = self.llamar(operacion::CREAR_SUPERFICIE, id, 0, 0, bytes_de(&cuerpo), None)?;
        self.recibir_superficie(c)
    }

    /// Memoria sin forma (órdenes, programas de la gráfica, datos).
    pub fn crear_bufer(&self, bytes: u64, sistema: bool) -> Res<Superficie> {
        let c = self.llamar(operacion::CREAR_BUFER, 0, bytes, u64::from(sistema), &[], None)?;
        self.recibir_superficie(c)
    }

    pub fn destruir(&self, superficie: Superficie) -> Res<()> {
        let id = superficie.id();
        drop(superficie);
        self.simple(operacion::DESTRUIR, id, 0, 0).map(|_| ())
    }

    /// Muestra una superficie; devuelve el instante en que quedó a la vista.
    pub fn mostrar(&self, superficie: u32, en_vsync: bool) -> Res<i64> {
        Ok(self.simple(operacion::MOSTRAR, superficie, u64::from(en_vsync), 0)?.a as i64)
    }

    pub fn plano(&self, superficie: u32, x: i32, y: i32, ancho: u32, alto: u32, alfa: u8) -> Res<()> {
        let cuerpo = CuerpoPlano { x, y, ancho, alto, alfa: u32::from(alfa), _relleno: 0 };
        self.llamar(operacion::PLANO, superficie, 0, 0, bytes_de(&cuerpo), None).map(|_| ())
    }

    pub fn cursor(&self, superficie: u32, punto_x: u32, punto_y: u32) -> Res<()> {
        self.simple(operacion::CURSOR, superficie, u64::from(punto_x), u64::from(punto_y)).map(|_| ())
    }

    pub fn mover_cursor(&self, x: i32, y: i32) -> Res<()> {
        self.simple(operacion::MOVER_CURSOR, 0, x as i64 as u64, y as i64 as u64).map(|_| ())
    }

    /// La tabla de gama (rojo, verde y azul de 16 bits por entrada), o la identidad.
    pub fn gama(&self, tabla: Option<&[[u16; 3]; ENTRADAS_GAMA]>) -> Res<()> {
        let mut cuerpo = Vec::new();
        if let Some(t) = tabla {
            for e in t {
                for v in e {
                    cuerpo.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        self.llamar(operacion::GAMA, 0, 0, 0, &cuerpo, None).map(|_| ())
    }

    pub fn esperar_vsync(&self) -> Res<i64> {
        Ok(self.simple(operacion::ESPERAR_VSYNC, 0, 0, 0)?.a as i64)
    }

    pub fn apagar(&self) -> Res<()> {
        self.simple(operacion::APAGAR, 0, 0, 0).map(|_| ())
    }

    pub fn suscribir(&self, mascara: u32) -> Res<Suscripcion> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::SUSCRIBIR, 0, u64::from(mascara), 0, &[], Some(&suyo))?;
        Ok(Suscripcion { canal: nuestro })
    }

    /// Una operación 2D (`operacion::COPIAR`, `LLENAR`…): (motor, valla).
    pub fn operar(&self, operacion: u32, cuerpo: &CuerpoCopia) -> Res<(u32, u64)> {
        let r = self.llamar(operacion, 0, 0, 0, bytes_de(cuerpo), None)?.respuesta;
        Ok((r.valor as u32, r.a))
    }

    pub fn esperar_valla(&self, motor: u32, valla: u64, plazo: Duracion) -> Res<()> {
        self.simple(operacion::ESPERAR_VALLA, motor, valla, plazo.como_ms()).map(|_| ())
    }

    pub fn mapear(&self, bufer: u32, direccion: u64, permisos: u64) -> Res<()> {
        self.simple(operacion::MAPEAR, bufer, direccion, permisos).map(|_| ())
    }

    /// Quita lo mapeado en `direccion`.
    pub fn desmapear(&self, direccion: u64) -> Res<()> {
        self.simple(operacion::DESMAPEAR, 0, direccion, 0).map(|_| ())
    }

    fn palabras(&self, operacion: u32, id: u32, palabras: &[u32]) -> Res<u64> {
        let cuerpo: Vec<u8> = palabras.iter().flat_map(|p| p.to_le_bytes()).collect();
        Ok(self.llamar(operacion, id, 0, 0, &cuerpo, None)?.respuesta.a)
    }

    /// Crea el espacio propio en la gráfica.
    pub fn abrir_espacio(&self) -> Res<()> {
        self.simple(operacion::ABRIR_ESPACIO, 0, 0, 0).map(|_| ())
    }

    /// Lo suelta, con sus mapas y trabajos.
    pub fn cerrar_espacio(&self) -> Res<()> {
        self.simple(operacion::CERRAR_ESPACIO, 0, 0, 0).map(|_| ())
    }

    /// Si un trabajo ya terminó, sin esperar; su fallo llega como error.
    pub fn terminado(&self, trabajo: u64) -> Res<bool> {
        Ok(self.llamar(operacion::ESTADO_TRABAJO, 0, trabajo, 0, &[], None)?.respuesta.valor == 1)
    }

    /// Manda órdenes propias (PM4 o SDMA) a un motor, con las direcciones del
    /// espacio propio; devuelve el trabajo.
    pub fn enviar(&self, motor: u32, ordenes: &[u32]) -> Res<u64> {
        self.palabras(operacion::ENVIAR, motor, ordenes)
    }

    /// Dibuja un cuadro en el espacio propio; devuelve el trabajo.
    pub fn dibujar(&self, cuadro: &Cuadro) -> Res<u64> {
        self.palabras(operacion::DIBUJAR, 0, &cuadro_red::codificar(cuadro))
    }

    /// Espera un trabajo y devuelve su fallo, si lo tuvo.
    pub fn esperar_trabajo(&self, trabajo: u64) -> Res<()> {
        self.simple(operacion::ESPERAR_TRABAJO, 0, trabajo, 0).map(|_| ())
    }

    /// La salida que puede sonar, si hay.
    pub fn audio(&self) -> Res<Option<Audio>> {
        let c = self.llamar(operacion::AUDIO, 0, 0, 0, &[], None)?;
        let datos = leer::<AudioRed>(&c.datos)?;
        if datos.hay == 0 {
            return Ok(None);
        }
        let inicio = size_of::<AudioRed>();
        let fin_eld = inicio + datos.eld_largo as usize;
        let corta = || ErrorVideo { error: Error::FormatoInvalido, texto: String::from("respuesta de AUDIO corta") };
        let eld = c.datos.get(inicio..fin_eld).ok_or_else(corta)?.to_vec();
        let descriptores = c
            .datos
            .get(fin_eld..fin_eld + 3 * datos.descriptores as usize)
            .ok_or_else(corta)?
            .chunks_exact(3)
            .map(|d| [d[0], d[1], d[2]])
            .collect();
        let monitor = AudioMonitor {
            descriptores,
            altavoces: datos.altavoces as u8,
            nombre: String::from(texto(&datos.nombre)),
            fabricante: datos.fabricante as u16,
            producto: datos.producto as u16,
            retraso: (datos.retraso != u32::MAX).then_some(((datos.retraso >> 8) as u8, datos.retraso as u8)),
        };
        Ok(Some(Audio { datos, eld, monitor }))
    }

    /// Corre en el servicio las comprobaciones de una parte (`protocolo::parte`).
    pub fn probar(&self, parte: u64) -> Res<String> {
        // Cambian modos y miden velocidades: tardan más que una petición.
        const PLAZO: Duracion = Duracion::desde_s(90);
        let mut completo = String::new();
        let c = self.llamar_en(PLAZO, operacion::PROBAR, 0, parte, 0, &[], None)?;
        completo.push_str(&c.texto);
        let total = c.respuesta.total as usize;
        // Si no cupo en una respuesta, se pide el resto (guardado en el servicio).
        while completo.len() < total {
            let c = self.llamar(operacion::PROBAR, 0, parte, completo.len() as u64, &[], None)?;
            if c.texto.is_empty() {
                break;
            }
            completo.push_str(&c.texto);
        }
        Ok(completo)
    }

    pub fn energia(&self) -> Res<nv::energia::InformeEnergia> {
        let c = self.llamar(operacion::ENERGIA, 0, 0, 0, &[], None)?;
        nv::energia::InformeEnergia::desde_bytes(&c.datos)
            .ok_or_else(|| ErrorVideo { error: Error::FormatoInvalido, texto: String::from("respuesta de ENERGIA corta") })
    }

    /// Ofrece por `canal` a `sonido` el audio de las gráficas que lo necesitan.
    pub fn puerta_sonido(&self, canal: &Canal) -> Res<()> {
        self.llamar(operacion::PUERTA_SONIDO, 0, 0, 0, &[], Some(canal))?;
        Ok(())
    }

    /// Ofrece por `canal` el ISP de cámara de la gráfica.
    pub fn puerta_isp(&self, canal: &Canal) -> Res<()> {
        self.llamar(operacion::PUERTA_ISP, 0, 0, 0, &[], Some(canal))?;
        Ok(())
    }

    /// Otra conexión con el servicio.
    pub fn conectar(&self) -> Res<Cliente> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR, 0, 0, 0, &[], Some(&suyo))?;
        Ok(Cliente::nuevo(nuestro))
    }

    /// Otra conexión que además puede fijar lo de la energía
    /// (`ajustar_graficas`) y ofrecer el ISP de cámara (`puerta_isp`). Solo la da una que ya pueda: la primera y las que
    /// salgan de ella así.
    pub fn conectar_con_mando(&self) -> Res<Cliente> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR, 0, 1, 0, &[], Some(&suyo))?;
        Ok(Cliente::nuevo(nuestro))
    }
}
