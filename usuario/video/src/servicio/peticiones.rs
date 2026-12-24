//! Las peticiones de los clientes (`protocolo`): cada una se comprueba entera
//! antes de tocar nada y su error viaja con la causa completa.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{Plano, bytes_de, leer};
use biblioteca as nv;
use nv::canal::Peticion as PeticionCanal;
use nv::interfaz::TipoObjeto;
use nv::{Canal, Error, Manija, eprintln};

use super::Servicio;
use super::enlace::falta;
use crate::dibujo::Cuadro;
use crate::interfaz::Falla;
use crate::protocolo::*;

/// Por qué no se pudo: el error del núcleo que va en `estado` y la causa.
pub struct Fallo {
    pub error: Error,
    pub texto: String,
}

impl Fallo {
    pub fn nuevo(error: Error, texto: String) -> Fallo {
        Fallo { error, texto }
    }

    pub fn argumento(texto: String) -> Fallo {
        Fallo::nuevo(Error::ArgumentoInvalido, texto)
    }

    pub fn memoria(f: Falla) -> Fallo {
        Fallo::nuevo(Error::SinMemoria, format!("{}", f))
    }

    pub fn nucleo(que: &str, e: Error) -> Fallo {
        Fallo::nuevo(e, format!("{}: {:?} ({})", que, e, e.nombre()))
    }
}

impl From<Falla> for Fallo {
    fn from(f: Falla) -> Fallo {
        Fallo::nuevo(Error::Hardware, format!("{}", f))
    }
}

#[derive(Default)]
struct Contesta {
    respuesta: Respuesta,
    texto: String,
    datos: Vec<u8>,
    manija: Option<Manija>,
}

impl Contesta {
    fn datos<T: Plano>(lista: &[T]) -> Contesta {
        let mut c = Contesta::default();
        c.respuesta.cantidad = lista.len() as u32;
        for e in lista {
            c.datos.extend_from_slice(bytes_de(e));
        }
        c
    }

    fn valor(valor: u64, a: u64) -> Contesta {
        let mut c = Contesta::default();
        c.respuesta.valor = valor;
        c.respuesta.a = a;
        c
    }

    /// Un trozo de `texto` desde `desde`, sin partir caracteres.
    fn trozo(texto: &str, desde: usize) -> Contesta {
        let mut c = Contesta::default();
        c.respuesta.total = texto.len() as u32;
        if desde < texto.len() && texto.is_char_boundary(desde) {
            let mut hasta = (desde + MAX_TEXTO).min(texto.len());
            while !texto.is_char_boundary(hasta) {
                hasta -= 1;
            }
            c.texto = String::from(&texto[desde..hasta]);
        }
        c
    }
}

fn cuerpo<T: Plano>(datos: &[u8]) -> Result<T, Fallo> {
    leer::<T>(datos).map_err(|e| Fallo::nuevo(e, format!("el cuerpo mide {} bytes y son {}", datos.len(), size_of::<T>())))
}

fn palabras(datos: &[u8]) -> Result<Vec<u32>, Fallo> {
    if datos.len() % 4 != 0 {
        return Err(Fallo::argumento(format!("{} bytes no son palabras enteras", datos.len())));
    }
    Ok(datos.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect())
}

/// La manija de canal que viaja con la petición.
fn canal(manijas: Vec<nv::canal::ManijaRecibida>) -> Result<Canal, Fallo> {
    match manijas.into_iter().next() {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Ok(Canal::desde_manija(m.manija)),
        _ => Err(Fallo::argumento(String::from("la petición no trae un canal"))),
    }
}

/// Lo que toca la gráfica: nada de esto se hace mientras el sistema duerme.
fn usa_hardware(op: u32) -> bool {
    !matches!(
        op,
        operacion::INFORME | operacion::ENERGIA | operacion::CONECTAR | operacion::SUSCRIBIR | operacion::ESTADO
    )
}

impl Servicio {
    pub fn atender_peticion(&mut self, clave: u64, p: PeticionCanal) {
        let PeticionCanal { id, datos, manijas } = p;
        let resultado = self.contestar(clave, &datos, manijas);
        let mut contesta = match resultado {
            Ok(c) => c,
            Err(f) => {
                let mut c = Contesta::default();
                c.respuesta.estado = -(f.error as i32);
                c.texto = f.texto;
                c
            }
        };
        // Una causa muy larga se recorta: el informe la guarda entera.
        if contesta.texto.len() > MAX_TEXTO {
            let mut n = MAX_TEXTO;
            while !contesta.texto.is_char_boundary(n) {
                n -= 1;
            }
            contesta.texto.truncate(n);
        }
        contesta.respuesta.texto_largo = contesta.texto.len() as u32;
        let mut mensaje = vec![];
        mensaje.extend_from_slice(bytes_de(&contesta.respuesta));
        mensaje.extend_from_slice(contesta.texto.as_bytes());
        mensaje.extend_from_slice(&contesta.datos);
        let Some(conexion) = self.conexiones.iter().find(|c| c.clave == clave) else { return };
        let enviado = match contesta.manija {
            Some(m) => conexion.canal.responder_con_manijas(id, &mensaje, vec![m]).map_err(|e| e.error),
            None => conexion.canal.responder(id, &mensaje),
        };
        if let Err(e) = enviado {
            if e != Error::ParCerrado {
                eprintln!("video: no se pudo responder: {:?} ({})", e, e.nombre());
            }
        }
    }

    fn contestar(&mut self, clave: u64, datos: &[u8], manijas: Vec<nv::canal::ManijaRecibida>) -> Result<Contesta, Fallo> {
        let p: Peticion = cuerpo(datos)?;
        let resto = &datos[size_of::<Peticion>()..];
        if self.dormido && usa_hardware(p.operacion) {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                String::from("el sistema se está durmiendo: el servicio no toca la gráfica hasta REANUDADO"),
            ));
        }
        Ok(match p.operacion {
            operacion::INFORME => {
                if p.a == 0 {
                    self.informe = self.armar_informe();
                }
                Contesta::trozo(&self.informe, p.a as usize)
            }
            operacion::CONECTORES => Contesta::datos(&self.conectores()?),
            operacion::EDID => Contesta { datos: self.edid(p.id as usize)?, ..Contesta::default() },
            operacion::MODOS => Contesta::datos(&self.modos(p.id as usize)?),
            operacion::ESTADO => Contesta::datos(&[self.estado(clave)?]),
            operacion::TOMAR => {
                self.tomar(clave)?;
                Contesta::default()
            }
            operacion::SOLTAR => {
                match &self.salida.duena {
                    Some((d, _)) if *d != clave => {
                        return Err(Fallo::nuevo(Error::Ocupado, String::from("la pantalla es de otra conexión")));
                    }
                    _ => self.liberar_pantalla(),
                }
                Contesta::default()
            }
            operacion::FIJAR_MODO => {
                Contesta::valor(u64::from(self.fijar_modo(clave, p.id as usize, cuerpo(resto)?)?), 0)
            }
            operacion::CREAR_SUPERFICIE | operacion::CREAR_BUFER => {
                let id = if p.operacion == operacion::CREAR_SUPERFICIE {
                    self.crear_superficie(clave, cuerpo(resto)?)?
                } else {
                    self.crear_bufer(clave, p.a, p.b != 0)?
                };
                let (red, manija) = match self.compartir(id) {
                    Ok(c) => c,
                    Err(f) => {
                        self.superficies.remove(&id);
                        return Err(f);
                    }
                };
                let mut c = Contesta::datos(&[red]);
                c.manija = Some(manija);
                c
            }
            operacion::DESTRUIR => {
                self.destruir(clave, p.id)?;
                Contesta::default()
            }
            operacion::MOSTRAR => Contesta::valor(0, self.mostrar(clave, p.id, p.a != 0)? as u64),
            operacion::PLANO => {
                self.plano(clave, p.id, cuerpo(resto)?)?;
                Contesta::default()
            }
            operacion::CURSOR => {
                self.cursor(clave, p.id, (p.a as u32, p.b as u32))?;
                Contesta::default()
            }
            operacion::MOVER_CURSOR => {
                self.mover_cursor(clave, p.a as i64 as i32, p.b as i64 as i32)?;
                Contesta::default()
            }
            operacion::GAMA => {
                self.gama(clave, resto)?;
                Contesta::default()
            }
            operacion::ESPERAR_VSYNC => Contesta::valor(0, self.esperar_vsync()? as u64),
            operacion::APAGAR => {
                self.apagar(clave)?;
                Contesta::default()
            }
            operacion::SUSCRIBIR => {
                let canal = canal(manijas)?;
                let mascara = p.a as u32;
                let c = self.conexiones.iter_mut().find(|c| c.clave == clave);
                if let Some(c) = c {
                    c.suscripcion = Some((nv::canal::Buzon::nuevo(canal), mascara));
                }
                self.mirar_conectores();
                Contesta::default()
            }
            operacion::COPIAR | operacion::LLENAR | operacion::MEZCLAR | operacion::ESCALAR | operacion::CONVERTIR => {
                Contesta::valor(0, self.acelerar(clave, p.operacion, cuerpo(resto)?)?.0)
            }
            operacion::ESPERAR_VALLA => {
                self.esperar_valla(p.id, p.a, p.b)?;
                Contesta::default()
            }
            operacion::MAPEAR => {
                self.mapear(clave, p.id, p.a, p.b)?;
                Contesta::default()
            }
            operacion::DESMAPEAR => {
                self.desmapear(clave, p.a)?;
                Contesta::default()
            }
            operacion::ENVIAR => Contesta::valor(0, self.ordenar(clave, p.id, &palabras(resto)?)?),
            operacion::DIBUJAR => {
                let cuadro: Cuadro = cuadro_red::decodificar(&palabras(resto)?).map_err(|f| Fallo::argumento(format!("{}", f)))?;
                Contesta::valor(0, self.dibujar(clave, &cuadro)?)
            }
            operacion::ESPERAR_TRABAJO => {
                self.esperar_trabajo(clave, p.a)?;
                Contesta::default()
            }
            operacion::ABRIR_ESPACIO => {
                self.abrir_espacio(clave)?;
                Contesta::default()
            }
            operacion::CERRAR_ESPACIO => {
                self.cerrar_espacio(clave)?;
                Contesta::default()
            }
            operacion::ESTADO_TRABAJO => Contesta::valor(u64::from(self.estado_trabajo(clave, p.a)?), 0),
            operacion::AUDIO => self.audio()?,
            operacion::PROBAR => {
                if p.b == 0 {
                    if self.salida.duena.as_ref().is_some_and(|d| d.0 != clave) {
                        return Err(Fallo::nuevo(Error::Ocupado, String::from("la pantalla es de otra conexión")));
                    }
                    self.pruebas = self.probar(p.a);
                }
                Contesta::trozo(&self.pruebas, p.b as usize)
            }
            operacion::ENERGIA => Contesta { datos: self.cuenta_energia.a_bytes().to_vec(), ..Contesta::default() },
            operacion::CONECTAR => {
                let canal = canal(manijas)?;
                self.agregar_conexion(canal).map_err(|e| Fallo::nucleo("observar la conexión nueva", e))?;
                Contesta::default()
            }
            otra => return Err(Fallo::nuevo(Error::NoSoportado, format!("operación {} desconocida", otra))),
        })
    }

    fn audio(&mut self) -> Result<Contesta, Fallo> {
        if self.equipo.is_none() {
            return Err(falta("la gráfica").into());
        }
        let mut red = AudioRed::default();
        let mut datos = Vec::new();
        if let Some((salida, monitor)) = self.salida_con_audio() {
            if let Some(a) = monitor.audio() {
                let eld = crate::edid::eld(&a, salida.hdmi);
                red = AudioRed {
                    hay: 1,
                    conector: salida.conector as u32,
                    tipo: if salida.hdmi { tipo_conector::HDMI } else { tipo_conector::DISPLAYPORT },
                    reloj_khz: salida.reloj_khz,
                    eld_largo: eld.len() as u32,
                    descriptores: a.descriptores.len() as u32,
                    altavoces: u32::from(a.altavoces),
                    retraso: a.retraso.map_or(u32::MAX, |(v, s)| u32::from(v) << 8 | u32::from(s)),
                    fabricante: u32::from(a.fabricante),
                    producto: u32::from(a.producto),
                    estado: self.salida.audio_estado,
                    ..AudioRed::default()
                };
                administrador::fijar_texto(&mut red.nombre, &a.nombre);
                datos = eld;
                for d in &a.descriptores {
                    datos.extend_from_slice(d);
                }
            }
        }
        let mut c = Contesta::datos(&[red]);
        c.datos.extend_from_slice(&datos);
        Ok(c)
    }

    fn armar_informe(&mut self) -> String {
        let mut s = String::from("video: gráfica Radeon integrada\n");
        self.etapas.informe(&mut s);
        s.push_str(&self.informe_salida());
        if let Some(e) = &self.equipo {
            e.memorias.vram.informe(&mut s);
            s.push_str(&format!("interrupción: {}\n", if e.interrupcion.is_some() { "MSI vinculada" } else { "sin interrupción" }));
            if let Some(m) = &e.motores {
                s.push_str(&m.informe());
                s.push('\n');
            }
            if let Some(p) = &e.pantalla {
                s.push_str(&p.informe(&*e.regs));
                s.push('\n');
            }
            if let Some(a) = &e.aceleracion {
                s.push_str(&a.informe());
                s.push('\n');
            }
            if let Some(d) = &e.dibujo {
                s.push_str(&d.informe());
                s.push('\n');
            }
            for f in e.regs.faltas() {
                s.push_str(&format!("aviso registros: {}\n", f));
            }
        }
        for linea in &self.diario {
            s.push_str(linea);
            s.push('\n');
        }
        s
    }
}
