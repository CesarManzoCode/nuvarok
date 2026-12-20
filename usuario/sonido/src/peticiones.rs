//! Lo que el servicio hace con cada petición de un cliente, con cada
//! interrupción de un controlador y con cada aviso de un pin.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer};
use biblioteca as nv;
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::interfaz::TipoObjeto;
use nv::{Canal, Error, eprintln};
use sonido::{MAX_BYTES_ESCRITURA, MAX_TEXTO_RESPUESTA, Peticion, Respuesta, conexion, flujo_estado, operacion};

use crate::fallo::Fallo;
use crate::flujo::{FlujoHw, formato_hda};
use crate::hdmi;
use crate::registros::*;
use crate::ruta;
use crate::servicio::{FlujoSrv, Servicio, medir_pin};

impl Servicio {
    // --- Conexiones -----------------------------------------------------------------------------

    pub fn atender_conexion(&mut self, clave: u64) {
        let Some(posicion) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        loop {
            let peticion = match self.conexiones[posicion].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    let conexion = self.conexiones.remove(posicion);
                    let _ = self.puerto.cancelar_espera(conexion.clave);
                    self.cerrar_flujos_de(conexion.clave);
                    return;
                }
                Err(e) => {
                    eprintln!("sonido: no se pudo leer una petición: {} ({:?})", e.nombre(), e);
                    return;
                }
            };
            self.atender_peticion(posicion, peticion);
        }
    }

    fn atender_peticion(&mut self, posicion: usize, p: PeticionCanal) {
        let id = p.id;
        let clave = self.conexiones[posicion].clave;
        let cabecera = match leer::<Peticion>(&p.datos) {
            Ok(c) => c,
            Err(e) => {
                self.responder_fallo(posicion, id, &Fallo::nuevo(e, "la petición es más corta que su cabecera"));
                return;
            }
        };
        let cuerpo = &p.datos[size_of::<Peticion>()..];
        // Entre SUSPENDIENDO y REANUDADO nada toca los controladores.
        let usa_hardware = matches!(
            cabecera.operacion,
            operacion::ABRIR
                | operacion::ESCRIBIR
                | operacion::VOLUMEN
                | operacion::SILENCIO
                | operacion::POSICION
                | operacion::VACIAR
                | operacion::CERRAR
        );
        let resultado = if self.en_reposo && usa_hardware { Err(self.error_en_reposo()) } else { match cabecera.operacion {
            operacion::LISTAR => self.listar(posicion, id),
            operacion::ABRIR => self.op_abrir(posicion, id, clave, &cabecera),
            operacion::ESCRIBIR => self.op_escribir(posicion, id, clave, &cabecera, cuerpo),
            operacion::VOLUMEN => self.op_volumen(posicion, id, &cabecera),
            operacion::SILENCIO => self.op_silencio(posicion, id, &cabecera),
            operacion::POSICION => self.op_posicion(posicion, id, clave, &cabecera, false),
            operacion::VACIAR => self.op_posicion(posicion, id, clave, &cabecera, true),
            operacion::CERRAR => self.op_cerrar(posicion, id, clave, &cabecera),
            operacion::INFORME => self.op_informe(posicion, id, &cabecera),
            operacion::SUSCRIBIR => self.op_suscribir(posicion, id, p.manijas),
            operacion::CONECTAR => self.op_conectar(posicion, id, p.manijas),
            operacion::ENERGIA => self.op_energia(posicion, id),
            otra => Err(Fallo::nuevo(Error::NoSoportado, format!("la operación {} no existe", otra))),
        } };
        if let Err(f) = resultado {
            self.responder_fallo(posicion, id, &f);
        }
    }

    pub(crate) fn responder(&self, posicion: usize, id: u32, mut r: Respuesta, texto: &str, resto: &[u8]) -> Result<(), Fallo> {
        r.texto_largo = texto.len() as u32;
        let mut bytes = Vec::with_capacity(size_of::<Respuesta>() + texto.len() + resto.len());
        bytes.extend_from_slice(bytes_de(&r));
        bytes.extend_from_slice(texto.as_bytes());
        bytes.extend_from_slice(resto);
        self.conexiones[posicion].canal.responder(id, &bytes).map_err(|e| Fallo::nuevo(e, "no se pudo escribir la respuesta"))
    }

    fn responder_fallo(&self, posicion: usize, id: u32, f: &Fallo) {
        let r = Respuesta { estado: -(f.error as i32), ..Respuesta::default() };
        let texto = if f.texto.len() > MAX_TEXTO_RESPUESTA { &f.texto[..corte(&f.texto, MAX_TEXTO_RESPUESTA)] } else { &f.texto };
        let _ = self.responder(posicion, id, r, texto, &[]);
    }

    fn canal_recibido(manijas: Vec<ManijaRecibida>) -> Result<Canal, Fallo> {
        let recibida = manijas.into_iter().next().ok_or_else(|| Fallo::nuevo(Error::ArgumentoInvalido, "la petición no trae el canal"))?;
        if recibida.tipo != Some(TipoObjeto::Canal) {
            return Err(Fallo::nuevo(Error::TipoIncorrecto, "la manija recibida no es un canal"));
        }
        Ok(Canal::desde_manija(recibida.manija))
    }

    // --- Operaciones ------------------------------------------------------------------------------

    fn listar(&self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let mut bytes = Vec::new();
        for s in &self.salidas {
            bytes.extend_from_slice(bytes_de(&self.salida_info(s)));
        }
        let r = Respuesta { cantidad: self.salidas.len() as u32, total: self.salidas.len() as u32, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &bytes)
    }

    fn op_informe(&self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let texto = crate::informe::generar(self);
        let desde = (p.valor as usize).min(texto.len());
        let desde = desde.min(corte(&texto, desde));
        let fin = desde + corte(&texto[desde..], MAX_TEXTO_RESPUESTA);
        let r = Respuesta { total: texto.len() as u32, ..Respuesta::default() };
        self.responder(posicion, id, r, &texto[desde..fin], &[])
    }

    fn op_suscribir(&mut self, posicion: usize, id: u32, manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        let canal = Self::canal_recibido(manijas)?;
        self.suscriptores.push(canal);
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    fn op_conectar(&mut self, posicion: usize, id: u32, manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        let canal = Self::canal_recibido(manijas)?;
        self.agregar_conexion(canal).map_err(|e| Fallo::nuevo(e, "PuertoObservar de la conexión nueva"))?;
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    fn op_volumen(&mut self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let si = p.id as usize;
        let volumen = p.valor.min(100);
        let (ci, cd) = {
            let s = self.salidas.get_mut(si).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay salida {}", si)))?;
            s.volumen = volumen;
            (s.ctl, s.codec)
        };
        if self.salidas[si].preparada {
            let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[ci]);
            let s = &self.salidas[si];
            let db = ruta::aplicar_volumen(ctl, codec, &s.ruta, volumen, s.silencio).map_err(|f| f.en("aplicar el volumen"))?;
            self.salidas[si].decimas_db = db;
        }
        let r = Respuesta { valor: volumen, ..Respuesta::default() };
        let texto = match self.salidas[si].decimas_db {
            Some(d) => format!("{}{}.{} dB", if d < 0 { "-" } else { "" }, d.abs() / 10, d.abs() % 10),
            None => String::from("sin amplificador ajustable en la ruta"),
        };
        self.responder(posicion, id, r, &texto, &[])
    }

    fn op_silencio(&mut self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let si = p.id as usize;
        let (ci, cd) = {
            let s = self.salidas.get_mut(si).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay salida {}", si)))?;
            s.silencio = p.valor != 0;
            (s.ctl, s.codec)
        };
        if self.salidas[si].preparada {
            let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[ci]);
            let s = &self.salidas[si];
            ruta::aplicar_volumen(ctl, codec, &s.ruta, s.volumen, s.silencio).map_err(|f| f.en("aplicar el silencio"))?;
        }
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    fn op_abrir(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        let (flujo, bytes_bufer, bytes_fragmento) = self.abrir_flujo(dueno, p)?;
        let r = Respuesta { valor: flujo, a: bytes_bufer as u64, b: bytes_fragmento as u64, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn posicion_flujo(&self, id: u32, dueno: u64) -> Result<usize, Fallo> {
        let i = self
            .flujos
            .iter()
            .position(|f| f.id == id)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay flujo {}", id)))?;
        if self.flujos[i].dueno != dueno {
            return Err(Fallo::nuevo(Error::SinDerechos, format!("el flujo {} es de otra conexión", id)));
        }
        Ok(i)
    }

    fn op_escribir(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion, datos: &[u8]) -> Result<(), Fallo> {
        let i = self.posicion_flujo(p.id, dueno)?;
        if datos.len() > MAX_BYTES_ESCRITURA {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("{} bytes de muestras en una petición; el máximo es {}", datos.len(), MAX_BYTES_ESCRITURA)));
        }
        let f = &mut self.flujos[i];
        let ctl = &mut self.controladores[f.ctl];
        f.hw.actualizar(ctl);
        if let Some(a) = f.hw.averia.take() {
            return Err(self.averia_con_contexto(i, a));
        }
        let f = &mut self.flujos[i];
        let n = f.hw.escribir(datos);
        if !f.hw.corriendo && !f.hw.drenando && f.hw.pendientes() >= 2 * f.hw.bytes_fragmento as u64 {
            f.hw.iniciar(&mut self.controladores[f.ctl]);
        }
        let r = Respuesta { valor: n as u32, total: f.hw.libres() as u32, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn op_posicion(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion, vaciar: bool) -> Result<(), Fallo> {
        let i = self.posicion_flujo(p.id, dueno)?;
        let f = &mut self.flujos[i];
        let ctl = &mut self.controladores[f.ctl];
        if vaciar {
            f.hw.vaciar(ctl);
        }
        f.hw.actualizar(ctl);
        if let Some(a) = f.hw.averia.take() {
            return Err(self.averia_con_contexto(i, a));
        }
        let f = &self.flujos[i];
        let mut estado = 0;
        if f.hw.corriendo {
            estado |= flujo_estado::CORRIENDO;
        }
        if f.hw.terminado() {
            estado |= flujo_estado::TERMINADO;
        }
        let r = Respuesta {
            valor: estado,
            total: f.hw.libres() as u32,
            a: f.hw.reproducidos,
            b: f.hw.aceptados,
            c: f.hw.vacios,
            ..Respuesta::default()
        };
        self.responder(posicion, id, r, "", &[])
    }

    fn op_cerrar(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        self.posicion_flujo(p.id, dueno)?;
        self.cerrar_flujo(p.id)?;
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    /// Completa la avería de un flujo con lo que dice del pin y, en HDMI/DP,
    /// de la falta de manejador de video.
    fn averia_con_contexto(&mut self, i: usize, a: Fallo) -> Fallo {
        let (si, ci) = (self.flujos[i].salida, self.flujos[i].ctl);
        let salida = &self.salidas[si];
        let mut texto = format!("{} (salida «{}»", a.texto, salida.nombre);
        if let Some(s) = &salida.sensor {
            texto.push_str(&format!(", sensor del pin {:#010x}", s.crudo));
        }
        texto.push(')');
        let codec = &self.codecs[salida.codec].codec;
        let d = codec.direccion;
        let conv = salida.ruta.conversor;
        let etiqueta = self.flujos[i].hw.etiqueta;
        let ctl = &mut self.controladores[ci];
        let lf = ctl.v12(d, conv, V_LEER_FLUJO_CANAL, 0).map(|v| format!("{:#x}", v)).unwrap_or_else(|f| format!("sin respuesta ({})", f.texto));
        let ff = ctl.v4(d, conv, V4_LEER_FORMATO, 0).map(|v| format!("{:#x}", v)).unwrap_or_else(|f| format!("sin respuesta ({})", f.texto));
        texto.push_str(&format!(". Conversor {:#04x}: flujo y canal {} (se pidió etiqueta {}), formato {}", conv, lf, etiqueta, ff));
        let es_hdmi = salida.tipo == sonido::tipo_salida::HDMI || salida.tipo == sonido::tipo_salida::DISPLAYPORT;
        if es_hdmi {
            texto.push_str(". El reloj de muestras de un puerto HDMI/DP lo da el bloque de audio de la GPU y lo programa el manejador de video; ");
            texto.push_str(crate::servicio::SIN_VIDEO);
            return Fallo::nuevo(Error::NoSoportado, texto);
        }
        Fallo::nuevo(a.error, texto)
    }

    // --- Flujos ------------------------------------------------------------------------------------

    pub fn abrir_flujo(&mut self, dueno: u64, p: &Peticion) -> Result<(u32, usize, usize), Fallo> {
        let si = p.id as usize;
        let info = {
            let s = self.salidas.get(si).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay salida {}", si)))?;
            self.salida_info(s)
        };
        let (ci, cd, pin, conv, tipo) = {
            let s = &self.salidas[si];
            (s.ctl, s.codec, s.pin, s.ruta.conversor, s.tipo)
        };
        if self.salidas[si].flujo.is_some() {
            return Err(Fallo::nuevo(Error::Ocupado, format!("la salida «{}» ya tiene un flujo abierto", self.salidas[si].nombre)));
        }
        if !self.salidas[si].utilizable {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la salida «{}» no se puede usar: {}", self.salidas[si].nombre, self.salidas[si].aviso)));
        }
        if let Some(otra) = self.salidas.iter().find(|o| o.flujo.is_some() && o.ctl == ci && o.codec == cd && o.ruta.conversor == conv) {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                format!("el conversor {:#04x} de la salida «{}» lo está usando la salida «{}»", conv, self.salidas[si].nombre, otra.nombre),
            ));
        }
        let (hz, bits, canales) = (p.frecuencia, p.bits, p.canales);
        if !info.admite_frecuencia(hz) {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la salida no admite {} Hz (máscara de frecuencias {:#05x})", hz, info.frecuencias)));
        }
        if !info.admite_bits(bits) {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la salida no admite {} bits (máscara de profundidades {:#04x})", bits, info.profundidades)));
        }
        if canales == 0 || canales > u32::from(info.canales_max) {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la salida admite hasta {} canales y se pidieron {}", info.canales_max, canales)));
        }
        let fmt = formato_hda(hz, bits, canales).ok_or_else(|| Fallo::nuevo(Error::NoSoportado, format!("{} Hz, {} bits, {} canales no tienen formato HDA", hz, bits, canales)))?;
        let es_hdmi = tipo == sonido::tipo_salida::HDMI || tipo == sonido::tipo_salida::DISPLAYPORT;
        if es_hdmi && hdmi::asignacion(canales).is_none() {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("HDMI/DP: {} canales no tienen asignación de canales (se manejan 1, 2, 6 y 8)", canales)));
        }
        let ctl_ref = &self.controladores[ci];
        let sd = (ctl_ref.iss..ctl_ref.iss + ctl_ref.oss)
            .find(|n| !self.flujos.iter().any(|f| f.ctl == ci && f.hw.sd == *n))
            .ok_or_else(|| Fallo::nuevo(Error::SinRecursos, format!("el controlador {} tiene {} flujos de salida y todos están en uso", ctl_ref.nombre, ctl_ref.oss)))?;
        let cuadro = match bits {
            8 => 1,
            16 => 2,
            _ => 4,
        } * canales as usize;
        let bps = u64::from(hz) * cuadro as u64;
        let (volumen, silencio) = (self.salidas[si].volumen, self.salidas[si].silencio);
        let digital = self.codecs[cd].codec.widget(conv).is_some_and(|w| w.es_digital());
        let d = self.codecs[cd].codec.direccion;
        let ctl = &mut self.controladores[ci];
        let codec = &self.codecs[cd].codec;
        let db = ruta::preparar_salida(ctl, codec, &self.salidas[si].ruta, volumen, silencio).map_err(|f| f.en("armar la ruta de salida"))?;
        let mut hw = FlujoHw::armar(ctl, sd, fmt, cuadro, bps).map_err(|f| f.en("armar el flujo"))?;
        let etiqueta = hw.etiqueta;
        let paso = (|| -> Result<(), Fallo> {
            ctl.v12(d, conv, V_FIJAR_POTENCIA, 0)?;
            ctl.v4(d, conv, V4_FIJAR_FORMATO, u32::from(fmt))?;
            ctl.v12(d, conv, V_FIJAR_FLUJO_CANAL, u32::from(etiqueta) << 4)?;
            if digital {
                ctl.v12(d, conv, V_FIJAR_DIGITAL1, 0x01)?;
            }
            if es_hdmi {
                hdmi::configurar_audio(ctl, d, pin, conv, canales).map_err(|f| f.en("configurar el audio HDMI/DP"))?;
            }
            let lf = ctl.v12(d, conv, V_LEER_FLUJO_CANAL, 0)? & 0xff;
            let ff = ctl.v4(d, conv, V4_LEER_FORMATO, 0)? & 0xffff;
            if lf != u32::from(etiqueta) << 4 || ff != u32::from(fmt) {
                return Err(Fallo::hardware(format!(
                    "el conversor {:#04x} no guardó lo escrito: flujo y canal {:#04x} (se escribió {:#04x}), formato {:#06x} (se escribió {:#06x})",
                    conv,
                    lf,
                    u32::from(etiqueta) << 4,
                    ff,
                    fmt
                )));
            }
            Ok(())
        })();
        if let Err(f) = paso {
            hw.soltar(ctl);
            return Err(f.en(&format!("configurar el conversor {:#04x} del códec {}", conv, d)));
        }
        let id = self.siguiente_flujo;
        self.siguiente_flujo += 1;
        let (bufer, fragmento) = (hw.bytes_bufer, hw.bytes_fragmento);
        self.flujos.push(FlujoSrv { id, salida: si, ctl: ci, dueno, hw });
        let s = &mut self.salidas[si];
        s.flujo = Some(id);
        s.preparada = true;
        s.decimas_db = db;
        Ok((id, bufer, fragmento))
    }

    pub fn cerrar_flujo(&mut self, id: u32) -> Result<(), Fallo> {
        let i = self
            .flujos
            .iter()
            .position(|f| f.id == id)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay flujo {}", id)))?;
        let mut f = self.flujos.remove(i);
        let ctl = &mut self.controladores[f.ctl];
        f.hw.soltar(ctl);
        let s = &mut self.salidas[f.salida];
        s.flujo = None;
        let (cd, conv, pin, tipo) = (s.codec, s.ruta.conversor, s.pin, s.tipo);
        let d = self.codecs[cd].codec.direccion;
        let mut errores: Vec<String> = Vec::new();
        if let Err(e) = ctl.v12(d, conv, V_FIJAR_FLUJO_CANAL, 0) {
            errores.push(e.texto);
        }
        if tipo == sonido::tipo_salida::HDMI || tipo == sonido::tipo_salida::DISPLAYPORT {
            if let Err(e) = ctl.v12(d, pin, V_HDMI_FIJAR_ENVIO_DIP, 0) {
                errores.push(e.texto);
            }
        }
        if errores.is_empty() {
            Ok(())
        } else {
            Err(Fallo::hardware(errores.join("; ")).en("cerrar el flujo"))
        }
    }

    // --- Avance de los flujos, interrupciones y avisos -------------------------------------------

    /// Lee la posición de cada flujo corriendo y limpia lo sonado.
    pub fn servir_flujos(&mut self) {
        for f in self.flujos.iter_mut() {
            let ctl = &mut self.controladores[f.ctl];
            f.hw.actualizar(ctl);
        }
    }

    pub fn hay_flujos_corriendo(&self) -> bool {
        self.flujos.iter().any(|f| f.hw.corriendo)
    }

    pub fn hay_controlador_sin_interrupcion(&self) -> bool {
        self.controladores.iter().any(|c| c.irq.is_none())
    }

    /// Atiende un controlador por su interrupción (o por sondeo si `confirmar` es falso).
    pub fn atender_controlador(&mut self, i: usize, confirmar: bool) {
        if self.en_reposo {
            // Entre SUSPENDIENDO y REANUDADO no se toca el hardware; la
            // interrupción se vuelve a pedir al reanudar.
            return;
        }
        let Some(ctl) = self.controladores.get_mut(i) else { return };
        let a = ctl.atender();
        ctl.interrupciones += u64::from(confirmar);
        if confirmar && let Some(irq) = &mut ctl.irq {
            irq.disparos += 1;
            if let Err(e) = irq.interrupcion.confirmar() {
                let t = format!("{}: InterrupcionConfirmar falló: {:?} ({})", ctl.nombre, e, e.nombre());
                eprintln!("sonido: {}", t);
                self.fallos.push(t);
            }
        }
        for e in &a.errores {
            let t = format!("{}: {}", self.controladores[i].nombre, e);
            eprintln!("sonido: {}", t);
            self.fallos.push(t);
        }
        if a.codecs != 0 {
            let t = format!(
                "{}: STATESTS cambió ({:#06x}); los códecs no se vuelven a recorrer mientras el servicio corre",
                self.controladores[i].nombre, a.codecs
            );
            eprintln!("sonido: {}", t);
            self.fallos.push(t);
        }
        if a.flujos_con_error != 0 {
            for f in self.flujos.iter_mut().filter(|f| f.ctl == i && a.flujos_con_error & (1 << f.hw.sd) != 0) {
                if f.hw.averia.is_none() {
                    f.hw.averia = Some(Fallo::hardware(format!("el controlador marcó error en el flujo {}: {}", f.hw.sd, a.errores.join("; "))));
                }
            }
        }
        self.atender_no_solicitadas(i);
    }

    /// Un pin avisó (respuesta no solicitada): se vuelve a medir y se avisa a los suscriptores si cambió.
    pub(crate) fn atender_no_solicitadas(&mut self, i: usize) {
        let pendientes = core::mem::take(&mut self.controladores[i].no_solicitadas);
        if pendientes.is_empty() {
            return;
        }
        let mut codecs: Vec<u8> = Vec::new();
        for (c, _) in pendientes {
            if !codecs.contains(&c) {
                codecs.push(c);
            }
        }
        let mut eventos = Vec::new();
        for direccion in codecs {
            for si in 0..self.salidas.len() {
                let (cd, pin, con_aviso) = {
                    let s = &self.salidas[si];
                    (s.codec, s.pin, s.etiqueta_aviso.is_some())
                };
                if self.salidas[si].ctl != i || self.codecs[cd].codec.direccion != direccion || !con_aviso {
                    continue;
                }
                let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[i]);
                let Some(w) = codec.widget(pin) else { continue };
                let m = medir_pin(ctl, codec, w);
                let es_hdmi = w.pin.as_ref().is_some_and(|p| p.es_hdmi_dp());
                let s = &mut self.salidas[si];
                let anterior = s.conexion;
                s.conexion = m.conexion;
                s.sensor = m.sensor;
                s.eld = m.eld;
                s.aviso = m.aviso;
                s.utilizable = !(es_hdmi && s.conexion != conexion::CONECTADA);
                if s.conexion != anterior {
                    let sin_preparar = !s.preparada && (s.conexion == conexion::CONECTADA || s.conexion == conexion::FIJA);
                    if sin_preparar {
                        match ruta::preparar_salida(ctl, codec, &s.ruta, s.volumen, s.silencio) {
                            Ok(db) => {
                                s.decimas_db = db;
                                s.preparada = true;
                            }
                            Err(f) => s.aviso = format!("{}no se pudo armar la ruta: {}", if s.aviso.is_empty() { "" } else { "· " }, f),
                        }
                    }
                    eventos.push((si, anterior));
                }
            }
            for ei in 0..self.entradas.len() {
                let (cd, pin, con_aviso) = {
                    let e = &self.entradas[ei];
                    (e.codec, e.ruta.pin, e.etiqueta_aviso.is_some())
                };
                if self.entradas[ei].ctl != i || self.codecs[cd].codec.direccion != direccion || !con_aviso {
                    continue;
                }
                let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[i]);
                let Some(w) = codec.widget(pin) else { continue };
                let m = medir_pin(ctl, codec, w);
                let e = &mut self.entradas[ei];
                e.conexion = m.conexion;
                e.sensor = m.sensor;
                if m.conexion != conexion::DESCONECTADA && e.armada.is_err() {
                    e.armada = ruta::preparar_entrada(ctl, codec, &e.ruta).map_err(|f| f.to_string());
                }
            }
        }
        for (si, anterior) in eventos {
            let aviso = self.evento(&self.salidas[si], anterior);
            self.suscriptores.retain(|c| c.escribir(bytes_de(&aviso)).is_ok());
        }
    }
}

/// Largo de `texto` que no supera `maximo` y termina en un límite de carácter.
fn corte(texto: &str, maximo: usize) -> usize {
    let mut n = maximo.min(texto.len());
    while !texto.is_char_boundary(n) {
        n -= 1;
    }
    n
}
