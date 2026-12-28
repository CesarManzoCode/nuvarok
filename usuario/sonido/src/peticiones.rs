//! Lo que el servicio hace con cada petición de un cliente, y el avance de
//! las mezclas y capturas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer};
use biblioteca as nv;
use nv::canal::{ManijaRecibida, Peticion as PeticionCanal};
use nv::interfaz::TipoObjeto;
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, eprintln};
use sonido::{FormatoPcm, MAX_BYTES_ESCRITURA, MAX_TEXTO_RESPUESTA, Peticion, Respuesta, flujo_estado, operacion};

use crate::fallo::Fallo;
use crate::servicio::{Revision, Servicio};

/// Lo que un `REVISAR` espera como mucho a las cargas en curso: menos de lo que
/// espera su cliente.
const PLAZO_REVISION_MS: u64 = 4_000;
/// `REVISAR` esperando a la vez; los que pasen se contestan enseguida.
const MAX_REVISIONES: usize = 32;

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
                | operacion::MIDI_ABRIR
                | operacion::MIDI_ESCRIBIR
        );
        let de_tocar = matches!(
            cabecera.operacion,
            operacion::LISTAR
                | operacion::ABRIR
                | operacion::ESCRIBIR
                | operacion::POSICION
                | operacion::VACIAR
                | operacion::CERRAR
                | operacion::VOLUMEN_FLUJO
                | operacion::SUSCRIBIR
                | operacion::CONECTAR
        );
        let resultado = if self.conexiones[posicion].solo_tocar && !de_tocar {
            Err(Fallo::nuevo(Error::SinDerechos, "esta conexión solo sirve para tocar"))
        } else if self.en_reposo && usa_hardware { Err(self.error_en_reposo()) } else { match cabecera.operacion {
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
            operacion::CONECTAR => self.op_conectar(posicion, id, cabecera.valor, p.manijas),
            operacion::ENERGIA => self.op_energia(posicion, id),
            operacion::PUERTA_GRAFICA => self.op_puerta_grafica(posicion, id, p.manijas),
            operacion::REVISAR => self.op_revisar(posicion, id),
            operacion::ENTRADAS => self.op_entradas(posicion, id),
            operacion::ABRIR_CAPTURA => self.op_abrir_captura(posicion, id, clave, &cabecera),
            operacion::LEER => self.op_leer(posicion, id, clave, &cabecera),
            operacion::VOLUMEN_FLUJO => self.op_volumen_flujo(posicion, id, clave, &cabecera),
            operacion::VOLUMEN_ENTRADA => self.op_volumen_entrada(posicion, id, &cabecera),
            operacion::MIDI_PUERTOS => self.op_midi_puertos(posicion, id),
            operacion::MIDI_ABRIR => self.op_midi_abrir(posicion, id, clave, &cabecera),
            operacion::MIDI_ESCRIBIR => self.op_midi_escribir(posicion, id, clave, &cabecera, cuerpo),
            operacion::MIDI_LEER => self.op_midi_leer(posicion, id, clave, &cabecera),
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
        let mut cuantas = 0;
        for s in self.salidas.iter().filter(|s| !s.retirada) {
            bytes.extend_from_slice(bytes_de(&self.salida_info(s)));
            cuantas += 1;
        }
        let r = Respuesta { cantidad: cuantas, total: cuantas, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &bytes)
    }

    fn op_entradas(&self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let mut bytes = Vec::new();
        let mut cuantas = 0;
        for e in self.entradas.iter().filter(|e| !e.retirada) {
            bytes.extend_from_slice(bytes_de(&self.entrada_info(e)));
            cuantas += 1;
        }
        let r = Respuesta { cantidad: cuantas, total: cuantas, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &bytes)
    }

    fn op_midi_puertos(&self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let mut bytes = Vec::new();
        let puertos = self.info_midi();
        for p in &puertos {
            bytes.extend_from_slice(bytes_de(p));
        }
        let cuantos = puertos.len() as u32;
        let r = Respuesta { cantidad: cuantos, total: cuantos, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &bytes)
    }

    fn op_midi_abrir(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        let abierto = self.abrir_midi(p.id, dueno)?;
        self.responder(posicion, id, Respuesta { valor: abierto, ..Respuesta::default() }, "", &[])
    }

    fn op_midi_escribir(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion, datos: &[u8]) -> Result<(), Fallo> {
        let n = self.escribir_midi(p.id, dueno, datos)?;
        self.responder(posicion, id, Respuesta { valor: n as u32, ..Respuesta::default() }, "", &[])
    }

    fn op_midi_leer(&mut self, posicion: usize, id: u32, dueno: u64, p: &Peticion) -> Result<(), Fallo> {
        let bytes = self.leer_midi(p.id, dueno, p.valor as usize)?;
        self.responder(posicion, id, Respuesta { valor: bytes.len() as u32, ..Respuesta::default() }, "", &bytes)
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

    /// Responde antes de pedir nada a `video`: la corriente puede tardar.
    fn op_puerta_grafica(&mut self, posicion: usize, id: u32, manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        // Por ella se pide soltar el sonido de una gráfica que se apaga.
        if !self.conexiones[posicion].mando {
            return Err(Fallo::nuevo(Error::SinDerechos, "la puerta de la gráfica solo la abre quien manda en el servicio"));
        }
        let canal = Self::canal_recibido(manijas)?;
        self.abrir_puerta_grafica(canal)?;
        self.responder(posicion, id, Respuesta::default(), "", &[])?;
        if !self.en_reposo {
            self.pedir_audio_grafica();
            for ci in 0..self.tarjetas.len() {
                self.buscar_codec_grafica(ci);
            }
        }
        Ok(())
    }

    fn op_conectar(&mut self, posicion: usize, id: u32, valor: u32, manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        let canal = Self::canal_recibido(manijas)?;
        let solo_tocar = valor == 1 || self.conexiones[posicion].solo_tocar;
        let mando = valor == 2;
        if mando && !self.conexiones[posicion].mando {
            return Err(Fallo::nuevo(Error::SinDerechos, "solo quien tiene el mando puede darlo"));
        }
        self.agregar_conexion(canal, solo_tocar, mando).map_err(|e| Fallo::nuevo(e, "PuertoObservar de la conexión nueva"))?;
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    /// Con módulos cargándose, contesta cuando terminen, sin detener a los demás.
    fn op_revisar(&mut self, posicion: usize, id: u32) -> Result<(), Fallo> {
        if self.hay_cargas() && self.revisiones.len() < MAX_REVISIONES {
            let clave = self.conexiones[posicion].clave;
            let hasta = Instante::ahora().mas(Duracion::desde_ms(PLAZO_REVISION_MS));
            self.revisiones.push(Revision { clave, id, hasta });
            return Ok(());
        }
        self.revisar_y_contestar(posicion, id)
    }

    /// Los `REVISAR` que ya no tienen que esperar.
    pub fn contestar_revisiones(&mut self) {
        if self.revisiones.is_empty() {
            return;
        }
        let cargando = self.hay_cargas();
        let (listas, faltan): (Vec<_>, Vec<_>) =
            core::mem::take(&mut self.revisiones).into_iter().partition(|r| !cargando || r.hasta.vencido());
        self.revisiones = faltan;
        for r in listas {
            let Some(posicion) = self.conexiones.iter().position(|c| c.clave == r.clave) else { continue };
            let resultado = if self.en_reposo { Err(self.error_en_reposo()) } else { self.revisar_y_contestar(posicion, r.id) };
            if let Err(f) = resultado {
                self.responder_fallo(posicion, r.id, &f);
            }
        }
    }

    fn revisar_y_contestar(&mut self, posicion: usize, id: u32) -> Result<(), Fallo> {
        let cambios = self.revisar()?;
        let r = Respuesta { cantidad: cambios, ..Respuesta::default() };
        self.responder(posicion, id, r, "", &[])
    }

    fn salida_viva(&self, id: u32) -> Result<usize, Fallo> {
        let si = id as usize;
        if self.salidas.get(si).is_none_or(|s| s.retirada) {
            return Err(Fallo::nuevo(Error::NoEncontrado, format!("no hay salida {}", si)));
        }
        Ok(si)
    }

    fn op_volumen(&mut self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let si = self.salida_viva(p.id)?;
        let volumen = p.valor.min(100);
        self.salidas[si].volumen = volumen;
        self.aplicar_volumen_salida(si).map_err(|f| Fallo::from(f).en("aplicar el volumen"))?;
        let r = Respuesta { valor: volumen, ..Respuesta::default() };
        let texto = decibelios(self.salidas[si].decimas_db);
        self.responder(posicion, id, r, &texto, &[])
    }

    fn op_volumen_entrada(&mut self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let ei = p.id as usize;
        let volumen = p.valor.min(100);
        let e = self
            .entradas
            .get_mut(ei)
            .filter(|e| !e.retirada)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay entrada {}", ei)))?;
        e.volumen = volumen;
        let (ci, codec, punto) = (e.tarjeta, e.codec, e.punto.id);
        let db = self
            .volumen_punto(ci, codec, punto, volumen, false)
            .map_err(|f| Fallo::from(f).en("aplicar el volumen de captura"))?;
        let r = Respuesta { valor: volumen, ..Respuesta::default() };
        self.responder(posicion, id, r, &decibelios(db), &[])
    }

    fn op_silencio(&mut self, posicion: usize, id: u32, p: &Peticion) -> Result<(), Fallo> {
        let si = self.salida_viva(p.id)?;
        self.salidas[si].silencio = p.valor != 0;
        self.aplicar_volumen_salida(si).map_err(|f| Fallo::from(f).en("aplicar el silencio"))?;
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
        let corriendo = self.mezcla_de(self.flujos[i].salida).is_some_and(|m| self.mezclas[m].corriendo);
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
            Err(_) => match self.posicion_lector(p.id, dueno) {
                Ok(i) => {
                    self.lectores.remove(i);
                    self.soltar_capturas_vacias()?;
                }
                // Ni de salida ni de captura: un puerto MIDI, o nada de eso.
                Err(_) if self.abiertos_midi.iter().any(|a| a.id == p.id) => self.cerrar_midi(p.id, dueno)?,
                Err(f) => return Err(f),
            },
        }
        self.responder(posicion, id, Respuesta::default(), "", &[])
    }

    // --- Avance ------------------------------------------------------------------------------------

    /// Avanza cada mezcla y cada captura.
    pub fn servir_flujos(&mut self) {
        if self.en_reposo {
            return;
        }
        // De atrás para adelante: una avería quita la suya de la lista (y una
        // tarjeta que se fue, todas las suyas).
        for i in (0..self.mezclas.len()).rev() {
            if i < self.mezclas.len() {
                self.mezclar(i);
            }
        }
        for i in (0..self.capturas.len()).rev() {
            if i < self.capturas.len() {
                self.capturar(i);
            }
        }
    }

    pub fn hay_flujos_corriendo(&self) -> bool {
        self.mezclas.iter().any(|m| m.corriendo) || self.capturas.iter().any(|c| c.corriendo)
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
