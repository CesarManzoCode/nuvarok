//! Lo que el servicio hace con cada petición de un cliente, con cada
//! interrupción de un controlador y con cada aviso de un pin, y el avance de
//! las mezclas y capturas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer};
use biblioteca as nv;
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::interfaz::TipoObjeto;
use nv::{Canal, Error, eprintln};
use sonido::{FormatoPcm, MAX_BYTES_ESCRITURA, MAX_TEXTO_RESPUESTA, Peticion, Respuesta, flujo_estado, operacion};

use crate::fallo::Fallo;
use crate::registros::*;
use crate::ruta;
use crate::servicio::Servicio;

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
                | operacion::REVISAR
                | operacion::ABRIR_CAPTURA
                | operacion::LEER
                | operacion::VOLUMEN_ENTRADA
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
            operacion::REVISAR => self.op_revisar(posicion, id),
            operacion::ENTRADAS => self.op_entradas(posicion, id),
            operacion::ABRIR_CAPTURA => self.op_abrir_captura(posicion, id, clave, &cabecera),
            operacion::LEER => self.op_leer(posicion, id, clave, &cabecera),
            operacion::VOLUMEN_FLUJO => self.op_volumen_flujo(posicion, id, clave, &cabecera),
            operacion::VOLUMEN_ENTRADA => self.op_volumen_entrada(posicion, id, &cabecera),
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

    fn op_entradas(&self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let mut bytes = Vec::new();
        for i in 0..self.entradas.len() {
            bytes.extend_from_slice(bytes_de(&self.entrada_info(i)));
        }
        let r = Respuesta { cantidad: self.entradas.len() as u32, total: self.entradas.len() as u32, ..Respuesta::default() };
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
        self.suscriptores.push(nv::canal::Buzon::nuevo(canal));
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    fn op_conectar(&mut self, posicion: usize, id: u32, manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        let canal = Self::canal_recibido(manijas)?;
        self.agregar_conexion(canal).map_err(|e| Fallo::nuevo(e, "PuertoObservar de la conexión nueva"))?;
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    fn op_revisar(&mut self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let cambios = self.revisar()?;
        let r = Respuesta { cantidad: cambios, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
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
        let texto = decibelios(self.salidas[si].decimas_db);
        self.responder(posicion, id, r, &texto, &[])
    }

    fn op_volumen_entrada(&mut self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let ei = p.id as usize;
        let volumen = p.valor.min(100);
        let (ci, cd) = {
            let e = self.entradas.get_mut(ei).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay entrada {}", ei)))?;
            e.volumen = volumen;
            (e.ctl, e.codec)
        };
        let (codec, ctl) = (&self.codecs[cd].codec, &mut self.controladores[ci]);
        let db = ruta::aplicar_volumen_captura(ctl, codec, &self.entradas[ei].ruta, volumen).map_err(|f| f.en("aplicar el volumen de captura"))?;
        let r = Respuesta { valor: volumen, ..Respuesta::default() };
        self.responder(posicion, id, r, &decibelios(db), &[])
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
        let formato = FormatoPcm { frecuencia: p.frecuencia, bits: p.bits, canales: p.canales };
        let (flujo, capacidad) = self.abrir_flujo(dueno, p.id, formato)?;
        let r = Respuesta { valor: flujo, a: capacidad as u64, b: (capacidad / 4).min(MAX_BYTES_ESCRITURA) as u64, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn op_abrir_captura(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        let formato = FormatoPcm { frecuencia: p.frecuencia, bits: p.bits, canales: p.canales };
        let (flujo, capacidad) = self.abrir_captura(dueno, p.id, formato)?;
        let r = Respuesta { valor: flujo, a: capacidad as u64, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn posicion_flujo(&self, id: u32, dueno: u64) -> Result<usize, Fallo> {
        let i = self
            .flujos
            .iter()
            .position(|f| f.id == id)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay flujo de salida {}", id)))?;
        if self.flujos[i].dueno != dueno {
            return Err(Fallo::nuevo(Error::SinDerechos, format!("el flujo {} es de otra conexión", id)));
        }
        Ok(i)
    }

    fn posicion_lector(&self, id: u32, dueno: u64) -> Result<usize, Fallo> {
        let i = self
            .lectores
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay flujo de captura {}", id)))?;
        if self.lectores[i].dueno != dueno {
            return Err(Fallo::nuevo(Error::SinDerechos, format!("el flujo {} es de otra conexión", id)));
        }
        Ok(i)
    }

    /// Mezcla lo que falte en la salida del flujo `i`.
    fn avanzar(&mut self, i: usize) {
        if let Some(mi) = self.mezcla_de(self.flujos[i].salida) {
            self.mezclar(mi);
        }
    }

    fn averia_de_flujo(&self, i: usize) -> Result<(), Fallo> {
        match &self.flujos[i].averia {
            Some(a) => Err(a.clone()),
            None => Ok(()),
        }
    }

    fn op_escribir(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion, datos: &[u8]) -> Result<(), Fallo> {
        let i = self.posicion_flujo(p.id, dueno)?;
        if datos.len() > MAX_BYTES_ESCRITURA {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("{} bytes de muestras en una petición; el máximo es {}", datos.len(), MAX_BYTES_ESCRITURA)));
        }
        self.avanzar(i);
        self.averia_de_flujo(i)?;
        let n = self.flujos[i].escribir(datos);
        self.avanzar(i);
        self.averia_de_flujo(i)?;
        let r = Respuesta { valor: n as u32, total: self.flujos[i].libres() as u32, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn op_posicion(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion, vaciar: bool) -> Result<(), Fallo> {
        let i = self.posicion_flujo(p.id, dueno)?;
        if vaciar {
            self.flujos[i].drenando = true;
        }
        self.avanzar(i);
        self.averia_de_flujo(i)?;
        let corriendo = self.mezcla_de(self.flujos[i].salida).is_some_and(|m| self.mezclas[m].hw.corriendo);
        let f = &self.flujos[i];
        let terminado = f.terminado();
        let mut estado = 0;
        if corriendo && !terminado {
            estado |= flujo_estado::CORRIENDO;
        }
        if terminado {
            estado |= flujo_estado::TERMINADO;
        }
        let r = Respuesta {
            valor: estado,
            total: f.libres() as u32,
            a: if terminado { f.aceptados } else { f.reproducidos },
            b: f.aceptados,
            c: f.vacios,
            ..Respuesta::default()
        };
        self.responder(posicion, id, r, "", &[])
    }

    fn op_leer(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        let i = self.posicion_lector(p.id, dueno)?;
        if let Some(c) = self.captura_de(self.lectores[i].entrada) {
            self.capturar(c);
        }
        if let Some(a) = &self.lectores[i].averia {
            return Err(a.clone());
        }
        let l = &mut self.lectores[i];
        let muestras = l.leer(p.valor as usize);
        let r = Respuesta { valor: muestras.len() as u32, a: l.entregados, b: l.capturados, c: l.perdidos, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &muestras)
    }

    fn op_volumen_flujo(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        let volumen = p.valor.min(100);
        match self.posicion_flujo(p.id, dueno) {
            Ok(i) => self.flujos[i].fijar_volumen(volumen),
            Err(_) => {
                let i = self.posicion_lector(p.id, dueno)?;
                self.lectores[i].fijar_volumen(volumen);
            }
        }
        let r = Respuesta { valor: volumen, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn op_cerrar(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        match self.posicion_flujo(p.id, dueno) {
            Ok(i) => {
                self.flujos.remove(i);
                self.soltar_mezclas_vacias()?;
            }
            Err(_) => {
                let i = self.posicion_lector(p.id, dueno)?;
                self.lectores.remove(i);
                self.soltar_capturas_vacias()?;
            }
        }
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    /// Completa la avería de una mezcla con lo que dice del pin y del conversor.
    pub fn averia_con_contexto(&mut self, mi: usize, a: Fallo) -> Fallo {
        let (si, ci, etiqueta) = (self.mezclas[mi].salida, self.mezclas[mi].ctl, self.mezclas[mi].hw.etiqueta);
        let hdmi = self.es_hdmi(si);
        let salida = &self.salidas[si];
        let mut texto = format!("{} (salida «{}»", a.texto, salida.nombre);
        if let Some(s) = &salida.sensor {
            texto.push_str(&format!(", sensor del pin {:#010x}", s.crudo));
        }
        texto.push(')');
        let presente = salida.sensor.as_ref().is_some_and(|s| s.presente);
        let d = self.codecs[salida.codec].codec.direccion;
        let conv = salida.ruta.conversor;
        let ctl = &mut self.controladores[ci];
        let lf = ctl.v12(d, conv, V_LEER_FLUJO_CANAL, 0).map(|v| format!("{:#x}", v)).unwrap_or_else(|f| format!("sin respuesta ({})", f.texto));
        let ff = ctl.v4(d, conv, V4_LEER_FORMATO, 0).map(|v| format!("{:#x}", v)).unwrap_or_else(|f| format!("sin respuesta ({})", f.texto));
        texto.push_str(&format!(". Conversor {:#04x}: flujo y canal {} (se pidió etiqueta {}), formato {}", conv, lf, etiqueta, ff));
        if hdmi {
            texto.push_str(". El reloj de muestras de un puerto HDMI/DP lo da el bloque de audio de la gráfica y lo programa el servicio de video con el módulo de esa gráfica");
            if !presente {
                texto.push_str(". ");
                texto.push_str(crate::servicio::SIN_PRESENCIA);
                return Fallo::nuevo(Error::NoSoportado, texto);
            }
        }
        Fallo::nuevo(a.error, texto)
    }

    // --- Avance, interrupciones y avisos ----------------------------------------------------------

    /// Avanza cada mezcla y cada captura.
    pub fn servir_flujos(&mut self) {
        if self.en_reposo {
            return;
        }
        // De atrás para adelante: una avería quita la suya de la lista.
        for i in (0..self.mezclas.len()).rev() {
            self.mezclar(i);
        }
        for i in (0..self.capturas.len()).rev() {
            self.capturar(i);
        }
    }

    pub fn hay_flujos_corriendo(&self) -> bool {
        self.mezclas.iter().any(|m| m.hw.corriendo) || self.capturas.iter().any(|c| c.hw.corriendo)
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
        // Los códecs que aparezcan se recorren en `REVISAR`.
        ctl.codecs |= a.codecs;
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
        if a.flujos_con_error != 0 {
            let marcados = a.flujos_con_error;
            let causa = a.errores.join("; ");
            let de_salida = self.mezclas.iter_mut().map(|m| (m.ctl, &mut m.hw));
            let de_entrada = self.capturas.iter_mut().map(|c| (c.ctl, &mut c.hw));
            for (_, hw) in de_salida.chain(de_entrada).filter(|(ci, hw)| *ci == i && marcados & (1 << hw.sd) != 0) {
                if hw.averia.is_none() {
                    hw.averia = Some(Fallo::hardware(format!("el controlador marcó error en el flujo {}: {}", hw.sd, causa)));
                }
            }
        }
        self.atender_no_solicitadas(i);
    }

    /// Un pin avisó (respuesta no solicitada): se vuelven a medir los de su
    /// códec y se avisa a los suscriptores si cambió algo.
    pub(crate) fn atender_no_solicitadas(&mut self, i: usize) {
        let pendientes = core::mem::take(&mut self.controladores[i].no_solicitadas);
        if pendientes.is_empty() {
            return;
        }
        let avisaron = |s: &Servicio, codec: usize, con_aviso: bool| {
            con_aviso && s.codecs[codec].ctl == i && pendientes.iter().any(|p| p.0 == s.codecs[codec].codec.direccion)
        };
        let mut eventos = Vec::new();
        for si in 0..self.salidas.len() {
            if avisaron(self, self.salidas[si].codec, self.salidas[si].etiqueta_aviso.is_some())
                && let Some(anterior) = self.medir_salida(si)
            {
                eventos.push((si, anterior));
            }
        }
        for ei in 0..self.entradas.len() {
            if avisaron(self, self.entradas[ei].codec, self.entradas[ei].etiqueta_aviso.is_some()) {
                self.medir_entrada(ei);
            }
        }
        self.avisar_cambios(eventos);
    }
}

fn decibelios(decimas: Option<i32>) -> String {
    match decimas {
        Some(d) => format!("{}{}.{} dB", if d < 0 { "-" } else { "" }, d.abs() / 10, d.abs() % 10),
        None => String::from("sin amplificador ajustable en la ruta"),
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
