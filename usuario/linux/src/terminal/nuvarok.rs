//! `nuvarok [orden…]` desde un programa de Linux: abre la terminal de Nuvarok, o
//! corre una orden suya, en la misma terminal.
//!
//! El guion `GUION` (superpuesto en la distribución) escribe en `/dev/nuvarok` el
//! directorio y la orden, cada parte con un 0 al final, y lee el código con que
//! acabó. Mientras tanto la terminal es de quien pidió el trabajo.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::Ordering;

use biblioteca::interfaz::senales;
use biblioteca::sinc::Mutex;
use biblioteca::{Canal, Error};
use entorno::codec::Lector;
use entorno::linux::Peticion;

use super::Terminal;
use crate::aplicaciones::a_nuvarok;
use crate::archivo::{Archivo, Estado, modo, numero_aparato};
use crate::archivos::virtuales::{self, Aparato};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar_con, ev};
use crate::hilo::Hilo;
use crate::reactor::{self, Observador};
use crate::usuario::{Destino, Origen};

pub const RUTA: &str = "/usr/local/bin/nuvarok";
pub const GUION: &str = r#"#!/bin/sh
# La terminal de Nuvarok: sin nada, entra en ella; con una orden, la corre.
exec 3<>/dev/nuvarok || exit 1
printf '%s\0' "$PWD" "$@" >&3 || exit 1
read -r codigo <&3 2>/dev/null
if [ -z "$codigo" ]; then
    echo "nuvarok: solo se abre desde una terminal de Nuvarok, en primer plano" >&2
    exit 1
fi
exit "$codigo"
"#;

const MAYOR: u32 = 10;
const MENOR: u32 = 240;
const TOPE: usize = 64 * 1024;

/// Las terminales cuyo dueño atiende el pedido, con el canal para decírselo.
static ATENDIDAS: Mutex<Vec<(Weak<Terminal>, Arc<Canal>)>> = Mutex::new(Vec::new());

/// Mientras viva, `nuvarok` funciona en esa terminal.
pub struct Atendida(Weak<Terminal>);

pub fn atender(t: &Arc<Terminal>, avisos: Canal) -> Atendida {
    let quien = Arc::downgrade(t);
    ATENDIDAS.tomar().push((quien.clone(), Arc::new(avisos)));
    Atendida(quien)
}

impl Drop for Atendida {
    fn drop(&mut self) {
        ATENDIDAS.tomar().retain(|a| !a.0.ptr_eq(&self.0));
    }
}

/// Registra `/dev/nuvarok`. Al arrancar.
pub fn arrancar() {
    virtuales::registrar(Aparato {
        ruta: String::from("nuvarok"),
        modo: modo::CARACTERES | 0o666,
        grupo: 0,
        mayor: MAYOR,
        menor: MENOR,
        abrir: Box::new(|_, _| Ok(Arc::new(Pedido::default()))),
    });
}

/// La espera de la respuesta.
struct Respuesta {
    canal: Canal,
    cola: Cola,
}

impl Observador for Respuesta {
    fn paso(&self, _senales: u32) {
        self.cola.despertar(ev::LECTURA);
    }
}

#[derive(Default)]
struct Pedido {
    escrito: Mutex<Vec<u8>>,
    /// Lo que falta por leer del código.
    contestado: Mutex<Vec<u8>>,
}

fn pedir(h: &Hilo, escrito: &[u8]) -> Res<u32> {
    let p = &h.proceso;
    let t = p.terminal.tomar().clone().ok_or(Errno::ENXIO)?;
    if !t.controla(p) || t.grupo_frente() != p.grupo.load(Ordering::SeqCst) {
        return Err(Errno::ENXIO);
    }
    let canal = ATENDIDAS.tomar().iter().find(|a| core::ptr::eq(a.0.as_ptr(), Arc::as_ptr(&t))).map(|a| a.1.clone());
    let canal = canal.ok_or(Errno::ENXIO)?;

    let mut partes = escrito.strip_suffix(&[0]).unwrap_or(escrito).split(|b| *b == 0).map(|b| String::from_utf8_lossy(b).into_owned());
    let actual = partes.next().unwrap_or_default();
    let directorio = a_nuvarok(&p.mundo.raiz, &actual).unwrap_or_default();
    let orden: Vec<String> = partes.collect();

    let (mio, suyo) = Canal::crear()?;
    canal
        .escribir_moviendo(&Peticion::bytes(&directorio, &orden), alloc::vec![suyo.en_manija()])
        .map_err(|e| Errno::from(e.error))?;
    let r = Arc::new(Respuesta { canal: mio, cola: Cola::nueva() });
    let observador: Arc<dyn Observador> = r.clone();
    let _observacion = reactor::observar(r.canal.manija(), senales::LEGIBLE | senales::PAR_CERRADO, &observador)?;
    // Las teclas son de la otra terminal: aquí solo lo corta su propia muerte.
    esperar_con(h, &[(&r.cola, ev::LECTURA)], None, false, || {
        match r.canal.leer() {
            Ok(m) => Some(Lector(&m.datos).u32().map_err(Errno::from)),
            Err(Error::DebeEsperar) => None,
            Err(_) => Some(Err(Errno::EIO)),
        }
    })
}

impl Archivo for Pedido {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        let escrito = core::mem::take(&mut *self.escrito.tomar());
        if !escrito.is_empty() {
            let codigo = pedir(h, &escrito)?;
            *self.contestado.tomar() = format!("{}\n", codigo).into_bytes();
        }
        let mut c = self.contestado.tomar();
        let n = d.poner(&c)?;
        c.drain(..n);
        Ok(n)
    }

    fn escribir(&self, _h: &Hilo, _posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let mut v = self.escrito.tomar();
        if v.len() + o.restante() > TOPE {
            return Err(Errno::E2BIG);
        }
        let mut trozo = alloc::vec![0u8; o.restante()];
        let n = o.sacar(&mut trozo)?;
        v.extend_from_slice(&trozo[..n]);
        Ok(n)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            aparato: 0x5,
            nodo: u64::from(MENOR) + 1,
            modo: modo::CARACTERES | 0o666,
            enlaces: 1,
            aparato_propio: numero_aparato(MAYOR, MENOR),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn nombre(&self) -> String {
        String::from("/dev/nuvarok")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
