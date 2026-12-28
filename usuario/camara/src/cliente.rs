//! El lado del programa que usa las cámaras o la televisión.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::camara::{
    Abierto, Consulta, Control, EstadoSenal, Extension, InfoCamara, InfoControl, InfoFrontal, Parametros, Pedido,
};
use controlador::remoto::{Escritor, Lector};
use nv::canal::Adjunto;
use nv::interfaz::{Instante, TipoObjeto, mapeo};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Error, Memoria};

use crate::permisos::{Clase, Decision, Regla};
use crate::protocolo::{self, PETICION, RESPUESTA, operacion, suceso};
use crate::ts::Programa;

/// Lo que tarda como mucho una operación: sintonizar y encender un sensor esperan.
const PLAZO: Duracion = Duracion::desde_s(20);

/// Un error del servicio, con su causa completa.
#[derive(Debug)]
pub struct Rechazo {
    pub error: Error,
    pub texto: String,
}

impl From<Error> for Rechazo {
    fn from(error: Error) -> Rechazo {
        Rechazo { error, texto: String::from(error.nombre()) }
    }
}

pub struct Cliente {
    canal: Canal,
}

struct Respondida {
    valor: u64,
    datos: Vec<u8>,
    manijas: Vec<nv::canal::ManijaRecibida>,
}

/// Un búfer de imagen compartido, de solo lectura.
pub struct Compartido {
    direccion: usize,
    largo: usize,
    _memoria: Memoria,
}

impl Compartido {
    fn mapear(memoria: Memoria, largo: usize) -> Result<Compartido, Rechazo> {
        let direccion = nv::memoria::mapear(&memoria, 0, largo, mapeo::LEER)?;
        Ok(Compartido { direccion, largo, _memoria: memoria })
    }

    /// Copia lo que quepa del búfer. El servicio no lo vuelve a escribir hasta
    /// que se devuelva.
    pub fn leer(&self, destino: &mut [u8]) -> usize {
        let n = destino.len().min(self.largo);
        // SEGURIDAD: `n` bytes dentro del mapeo propio; `destino` es otra memoria.
        unsafe { core::ptr::copy_nonoverlapping(self.direccion as *const u8, destino.as_mut_ptr(), n) };
        n
    }

    pub fn largo(&self) -> usize {
        self.largo
    }
}

impl Drop for Compartido {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es propio y nadie más tiene su dirección.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

/// Un suceso ya separado.
pub enum Suceso {
    Cuadro { flujo: u32, indice: u32, largo: usize, marca_ns: i64, secuencia: u32, defectuoso: bool },
    Foto { camara: u32, abierto: Abierto, datos: Compartido },
    Fallo { flujo: u32, texto: String },
    Cambio,
    PedidoPermiso { clase: Clase, programa: String },
    EnUso { camara: u32, en_uso: bool, programa: String },
    Obturador { camara: u32, cerrado: bool },
    Disparador { camara: u32, apretado: bool },
    Ts { flujo: u32, datos: Vec<u8> },
    Control { camara: u32, control: Control, valor: i64 },
}

/// El extremo por el que llegan los sucesos de un flujo o de una suscripción.
pub struct Sucesos {
    pub canal: Canal,
}

impl Sucesos {
    pub fn esperar(&self, plazo: Instante) -> Result<Suceso, Rechazo> {
        let mensaje = self.canal.esperar_mensaje(plazo)?;
        let mut l = Lector::nuevo(&mensaje.datos);
        let malo = || Rechazo { error: Error::FormatoInvalido, texto: String::from("un suceso mal formado") };
        let (tipo, id) = (l.u32().map_err(|_| malo())?, l.u32().map_err(|_| malo())?);
        let (a, b, c) = (l.u64().map_err(|_| malo())?, l.u64().map_err(|_| malo())?, l.u64().map_err(|_| malo())?);
        let resto = mensaje.datos.get(32..).unwrap_or(&[]);
        Ok(match tipo {
            suceso::CUADRO => Suceso::Cuadro {
                flujo: id,
                indice: a as u32,
                largo: b as usize,
                marca_ns: c as i64,
                secuencia: l.u32().map_err(|_| malo())?,
                defectuoso: l.u32().map_err(|_| malo())? != 0,
            },
            suceso::FOTO => {
                let abierto = protocolo::leer_abierto(&mut l).map_err(|_| malo())?;
                let memoria = mensaje
                    .manijas
                    .into_iter()
                    .next()
                    .filter(|m| m.tipo == Some(TipoObjeto::Memoria))
                    .ok_or_else(malo)?;
                let datos = Compartido::mapear(Memoria::desde_manija(memoria.manija), a as usize)?;
                Suceso::Foto { camara: id, abierto, datos }
            }
            suceso::FALLO => Suceso::Fallo { flujo: id, texto: protocolo::texto_de(resto) },
            suceso::PEDIDO_PERMISO => Suceso::PedidoPermiso {
                clase: Clase::de_numero(a as u32).ok_or_else(malo)?,
                programa: protocolo::texto_de(resto),
            },
            suceso::EN_USO => Suceso::EnUso { camara: id, en_uso: a != 0, programa: protocolo::texto_de(resto) },
            suceso::OBTURADOR => Suceso::Obturador { camara: id, cerrado: a != 0 },
            suceso::DISPARADOR => Suceso::Disparador { camara: id, apretado: a != 0 },
            suceso::TS => Suceso::Ts { flujo: id, datos: resto.to_vec() },
            suceso::CONTROL => {
                Suceso::Control { camara: id, control: Control::de_numero(a as u32).ok_or_else(malo)?, valor: b as i64 }
            }
            _ => Suceso::Cambio,
        })
    }
}

/// Un flujo abierto.
pub struct Flujo {
    pub id: u32,
    pub abierto: Abierto,
    pub buferes: Vec<Arc<Compartido>>,
    pub sucesos: Sucesos,
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal }
    }

    fn llamar(&self, op: u32, id: u32, a: u64, b: u64, cuerpo: &[u8], adjunto: &[Adjunto<'_>]) -> Result<Respondida, Rechazo> {
        let mut p = Escritor::nuevo();
        p.u32(op).u32(id).u64(a).u64(b).crudo(cuerpo);
        let bytes = p.terminar();
        debug_assert!(bytes.len() >= PETICION);
        let m = self.canal.llamar_con_manijas(&bytes, adjunto, plazo_en(PLAZO))?;
        let corto = || Rechazo { error: Error::FormatoInvalido, texto: String::from("una respuesta cortada") };
        let mut l = Lector::nuevo(&m.datos);
        let estado = l.u32().map_err(|_| corto())? as i32;
        let texto = l.u32().map_err(|_| corto())? as usize;
        let valor = l.u64().map_err(|_| corto())?;
        let resto = m.datos.get(RESPUESTA..).ok_or_else(corto)?;
        let (texto, datos) = resto.split_at_checked(texto).ok_or_else(corto)?;
        if let Err(error) = nv::interfaz::resultado(i64::from(estado)) {
            return Err(Rechazo { error, texto: protocolo::texto_de(texto) });
        }
        Ok(Respondida { valor, datos: datos.to_vec(), manijas: m.manijas })
    }

    /// Una lista, que puede llegar en varias respuestas: `valor` son todos los
    /// que hay y cada una dice cuántos trae.
    fn lista<T>(&self, op: u32, id: u32, leer: impl Fn(&mut Lector<'_>) -> Result<T, controlador::Fallo>) -> Result<Vec<T>, Rechazo> {
        let de_fallo = |f: controlador::Fallo| Rechazo { error: f.error(), texto: f.texto };
        let mut todos = Vec::new();
        loop {
            let r = self.llamar(op, id, todos.len() as u64, 0, &[], &[])?;
            let mut l = Lector::nuevo(&r.datos);
            let n = l.u32().map_err(de_fallo)?;
            for _ in 0..n.min(4096) {
                todos.push(leer(&mut l).map_err(de_fallo)?);
            }
            if n == 0 || todos.len() as u64 >= r.valor.min(4096) {
                return Ok(todos);
            }
        }
    }

    /// Las unidades de extensión: unidad, GUID y selectores.
    pub fn extensiones(&self, camara: u32) -> Result<Vec<Extension>, Rechazo> {
        self.lista(operacion::EXTENSIONES, camara, protocolo::leer_extension)
    }

    pub fn informe(&self) -> Result<String, Rechazo> {
        let mut texto = Vec::new();
        loop {
            let r = self.llamar(operacion::INFORME, 0, texto.len() as u64, 0, &[], &[])?;
            texto.extend_from_slice(&r.datos);
            if r.datos.is_empty() || texto.len() as u64 >= r.valor {
                return Ok(protocolo::texto_de(&texto));
            }
        }
    }

    pub fn camaras(&self) -> Result<Vec<(u32, InfoCamara)>, Rechazo> {
        self.lista(operacion::CAMARAS, 0, protocolo::leer_camara)
    }

    pub fn controles(&self, camara: u32) -> Result<Vec<InfoControl>, Rechazo> {
        self.lista(operacion::CONTROLES, camara, protocolo::leer_control)
    }

    pub fn leer_control(&self, camara: u32, control: Control) -> Result<i64, Rechazo> {
        Ok(self.llamar(operacion::LEER_CONTROL, camara, u64::from(control.numero()), 0, &[], &[])?.valor as i64)
    }

    pub fn fijar_control(&self, camara: u32, control: Control, valor: i64) -> Result<(), Rechazo> {
        self.llamar(operacion::FIJAR_CONTROL, camara, u64::from(control.numero()), valor as u64, &[], &[])?;
        Ok(())
    }

    pub fn consultar_extension(&self, camara: u32, unidad: u8, selector: u8, consulta: Consulta) -> Result<Vec<u8>, Rechazo> {
        let a = u64::from(unidad) << 8 | u64::from(selector);
        Ok(self.llamar(operacion::CONSULTAR_EXTENSION, camara, a, consulta as u64, &[], &[])?.datos)
    }

    pub fn fijar_extension(&self, camara: u32, unidad: u8, selector: u8, datos: &[u8]) -> Result<(), Rechazo> {
        let a = u64::from(unidad) << 8 | u64::from(selector);
        self.llamar(operacion::FIJAR_EXTENSION, camara, a, 0, datos, &[])?;
        Ok(())
    }

    /// Abre un flujo con `cuantos` búferes. Con `DebeEsperar`, el dueño todavía
    /// no decidió si este programa puede: se vuelve a intentar.
    pub fn abrir(&self, camara: u32, pedido: &Pedido, cuantos: u32) -> Result<Flujo, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        let mut e = Escritor::nuevo();
        protocolo::escribir_pedido(&mut e, pedido);
        let r = self.llamar(operacion::ABRIR, camara, u64::from(cuantos), 0, &e.terminar(), &[Adjunto::igual(&suyo)])?;
        let abierto = protocolo::leer_abierto(&mut Lector::nuevo(&r.datos))
            .map_err(|f| Rechazo { error: f.error(), texto: f.texto })?;
        let mut buferes = Vec::new();
        for m in r.manijas {
            if m.tipo == Some(TipoObjeto::Memoria) {
                buferes.push(Arc::new(Compartido::mapear(Memoria::desde_manija(m.manija), abierto.largo)?));
            }
        }
        Ok(Flujo { id: r.valor as u32, abierto, buferes, sucesos: Sucesos { canal: nuestro } })
    }

    pub fn empezar(&self, flujo: u32) -> Result<(), Rechazo> {
        self.llamar(operacion::EMPEZAR, flujo, 0, 0, &[], &[])?;
        Ok(())
    }

    pub fn devolver(&self, flujo: u32, indice: u32) -> Result<(), Rechazo> {
        self.llamar(operacion::DEVOLVER, flujo, u64::from(indice), 0, &[], &[])?;
        Ok(())
    }

    pub fn cerrar(&self, flujo: u32) -> Result<(), Rechazo> {
        self.llamar(operacion::CERRAR, flujo, 0, 0, &[], &[])?;
        Ok(())
    }

    /// Pide una foto: llega como `Suceso::Foto` por lo que devuelve.
    pub fn foto(&self, camara: u32, pedido: &Pedido) -> Result<Sucesos, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        let mut e = Escritor::nuevo();
        protocolo::escribir_pedido(&mut e, pedido);
        self.llamar(operacion::FOTO, camara, 0, 0, &e.terminar(), &[Adjunto::igual(&suyo)])?;
        Ok(Sucesos { canal: nuestro })
    }

    pub fn frontales(&self) -> Result<Vec<(u32, InfoFrontal)>, Rechazo> {
        self.lista(operacion::FRONTALES, 0, protocolo::leer_frontal)
    }

    pub fn sintonizar(&self, frontal: u32, parametros: &Parametros) -> Result<(), Rechazo> {
        let mut e = Escritor::nuevo();
        protocolo::escribir_parametros(&mut e, parametros);
        self.llamar(operacion::SINTONIZAR, frontal, 0, 0, &e.terminar(), &[])?;
        Ok(())
    }

    pub fn senal(&self, frontal: u32) -> Result<EstadoSenal, Rechazo> {
        let r = self.llamar(operacion::SENAL, frontal, 0, 0, &[], &[])?;
        protocolo::leer_senal(&mut Lector::nuevo(&r.datos)).map_err(|f| Rechazo { error: f.error(), texto: f.texto })
    }

    /// Los programas del múltiplex sintonizado. Con `DebeEsperar`, todavía se
    /// están juntando sus tablas.
    pub fn programas(&self, frontal: u32) -> Result<Vec<Programa>, Rechazo> {
        self.lista(operacion::PROGRAMAS, frontal, protocolo::leer_programa)
    }

    /// El transporte de un programa (o de los PID dados, o entero).
    pub fn abrir_ts(&self, frontal: u32, programa: u16, pids: &[u16]) -> Result<(u32, Sucesos), Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        let mut e = Escritor::nuevo();
        for &p in pids {
            e.u16(p);
        }
        let r = self.llamar(operacion::ABRIR_TS, frontal, u64::from(programa), 0, &e.terminar(), &[Adjunto::igual(&suyo)])?;
        Ok((r.valor as u32, Sucesos { canal: nuestro }))
    }

    pub fn suscribir(&self) -> Result<Sucesos, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::SUSCRIBIR, 0, 0, 0, &[], &[Adjunto::igual(&suyo)])?;
        Ok(Sucesos { canal: nuestro })
    }

    /// `decision` `None` quita la regla. Solo la conexión del dueño.
    pub fn fijar_permiso(&self, programa: &str, clase: Clase, decision: Option<Decision>) -> Result<(), Rechazo> {
        let d = decision.map_or(3, Decision::numero);
        self.llamar(operacion::FIJAR_PERMISO, 0, u64::from(clase.numero()), u64::from(d), programa.as_bytes(), &[])?;
        Ok(())
    }

    /// Las reglas de permiso; las de programa vacío son las de los demás. Solo la
    /// conexión del dueño.
    pub fn permisos(&self) -> Result<Vec<(String, Clase, Decision)>, Rechazo> {
        self.lista(operacion::PERMISOS, 0, |l| {
            let clase = Clase::de_numero(l.u32()?);
            let decision = Decision::de_numero(l.u32()?);
            let programa = l.texto()?;
            match (clase, decision) {
                (Some(c), Some(d)) => Ok((programa, c, d)),
                _ => Err(controlador::Fallo::protocolo("un permiso que no existe")),
            }
        })
    }

    /// Lo que espera respuesta del dueño. Solo su conexión.
    pub fn pedidos(&self) -> Result<Vec<(String, Clase)>, Rechazo> {
        self.lista(operacion::PEDIDOS, 0, |l| {
            let clase = Clase::de_numero(l.u32()?);
            let _decision = l.u32()?;
            let programa = l.texto()?;
            clase.map(|c| (programa, c)).ok_or_else(|| controlador::Fallo::protocolo("un pedido que no existe"))
        })
    }

    /// Otra conexión por esta, para `programa` (vacío: otra del dueño). Solo el
    /// dueño o un delegado.
    pub fn conectar(&self, programa: &str) -> Result<Canal, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR, 0, 0, 0, programa.as_bytes(), &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }

    /// Manda una operación sin esperar la respuesta: para quien no puede
    /// frenarse en un servicio que aún arranca. Lo pedido queda en cola.
    fn encargar(&self, op: u32, a: u64, cuerpo: &[u8], canal: Option<Canal>) -> Result<(), Rechazo> {
        // Las respuestas de los encargos anteriores.
        while self.canal.leer().is_ok() {}
        let mut p = Escritor::nuevo();
        // El identificador de transacción y después la petición.
        p.u32(0).u32(op).u32(0).u64(a).u64(0).crudo(cuerpo);
        match canal {
            Some(c) => self.canal.escribir_moviendo(&p.terminar(), alloc::vec![c.en_manija()]).map_err(|e| Rechazo::from(e.error)),
            None => self.canal.escribir(&p.terminar()).map_err(Rechazo::from),
        }
    }

    /// Le da una conexión con `archivos` donde guardar las reglas.
    pub fn encargar_almacen(&self, archivos: Canal) -> Result<(), Rechazo> {
        self.encargar(operacion::ALMACEN, 0, &[], Some(archivos))
    }

    /// Una conexión más, del dueño (nombre vacío) o de `programa`.
    pub fn encargar_conexion(&self, programa: &str) -> Result<Canal, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        self.encargar(operacion::CONECTAR, 0, programa.as_bytes(), Some(suyo))?;
        Ok(nuestro)
    }

    /// Una del dueño que se le puede quitar a quien la reciba (`encargar_revocar`).
    pub fn encargar_conexion_marcada(&self, marca: u32) -> Result<Canal, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        self.encargar(operacion::CONECTAR, u64::from(marca), &[], Some(suyo))?;
        Ok(nuestro)
    }

    /// Cierra las conexiones con esa marca.
    pub fn encargar_revocar(&self, marca: u32) -> Result<(), Rechazo> {
        self.encargar(operacion::REVOCAR, u64::from(marca), &[], None)
    }

    /// Una conexión desde la que `nombre` abre las de sus programas.
    pub fn encargar_delegada(&self, nombre: &str) -> Result<Canal, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        self.encargar(operacion::DELEGAR, 0, nombre.as_bytes(), Some(suyo))?;
        Ok(nuestro)
    }

    /// Le da el canal por el que usa el ISP de cámara de la gráfica.
    pub fn encargar_puerta_isp(&self, canal: Canal) -> Result<(), Rechazo> {
        self.encargar(operacion::PUERTA_ISP, 0, &[], Some(canal))
    }

    /// Las reglas de la configuración, que mandan sobre las guardadas. Solo el
    /// dueño.
    pub fn configurar_permisos(&self, reglas: &[Regla]) -> Result<(), Rechazo> {
        let mut texto = String::new();
        for (programa, clase, decision) in reglas.iter().filter(|r| crate::permisos::nombre_valido(&r.0)) {
            for trozo in [clase.palabra(), "\t", decision.palabra(), "\t", programa.as_str(), "\n"] {
                texto.push_str(trozo);
            }
        }
        self.llamar(operacion::CONFIGURAR, 0, 0, 0, texto.as_bytes(), &[])?;
        Ok(())
    }

    /// Otra conexión, para dársela a un programa: sus permisos son los suyos.
    /// Solo la conexión del dueño.
    pub fn conectar_programa(&self, programa: &str) -> Result<Canal, Rechazo> {
        let (nuestro, suyo) = Canal::crear()?;
        self.llamar(operacion::CONECTAR, 0, 0, 0, programa.as_bytes(), &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }
}
