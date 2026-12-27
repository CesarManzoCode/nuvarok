//! La orden `bluetooth`: buscar, emparejar con código, conectar, olvidar, ver
//! la batería y pasar archivos. Lo que se quiere que quede (encendido, visible,
//! nombre) se guarda en la configuración.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use bluetooth::Cliente;
use bluetooth::objetos::{self, Estado, op};
use bluetooth::presentacion;
use bluetooth::protocolo::{Aparato, Aviso};
use bluetooth_pila::datos::{Direccion, TipoDireccion};
use bluetooth_pila::seguridad::{Capacidad, Pregunta, Respuesta};
use entorno::sesion;
use nv::Canal;
use nv::tiempo::{Duracion, Instante};

use crate::shell::{Es, Hecho, Shell};

const PASO: Duracion = Duracion::desde_ms(200);
const PLAZO_EMPAREJAR_S: u64 = 90;
const BUSQUEDA_S: u64 = 10;

fn falla(f: bluetooth::cliente::Fallo) -> String {
    f.texto
}

impl Shell {
    fn bt(&self) -> Result<Cliente, String> {
        let c = self.sistema.canal(sesion::BLUETOOTH).map_err(|f| format!("el servicio de Bluetooth no está: {f}"))?;
        Ok(Cliente::nuevo(c))
    }

    fn ajustar(&mut self, clave: &str, valor: &str) -> Hecho {
        self.configuracion.fijar(clave, valor, Some(&self.ancla)).map_err(|f| alloc::format!("{}", f)).map(drop)
    }

    fn lista_bt(&self, es: &mut Es, lista: &[Aparato]) {
        if lista.is_empty() {
            self.linea(es, "no hay aparatos; «bluetooth buscar» encuentra los que estén cerca y visibles");
        }
        for (i, a) in lista.iter().enumerate() {
            let l = format!("{:>3}  {}  {}  {}", i + 1, a.direccion, presentacion::nombre(a), presentacion::situacion(a));
            self.linea(es, l.trim_end());
        }
    }

    fn elegido(&self, b: &Cliente, que: &str) -> Result<Aparato, String> {
        let lista = b.aparatos().map_err(falla)?;
        presentacion::elegir(&lista, que).cloned()
    }

    /// Duerme un paso; `Err` con ctrl+C.
    fn paso_bt(&self) -> Hecho {
        self.consola.seguir()?;
        nv::hilo::dormir(PASO);
        Ok(())
    }

    /// Contesta las preguntas del emparejamiento de `de` (o de cualquiera) hasta
    /// que termine o pase el plazo.
    fn atender_emparejamiento(&mut self, es: &mut Es, b: &Cliente, avisos: &bluetooth::cliente::Avisos, de: Option<Direccion>, plazo_s: u64) -> Result<Direccion, String> {
        let limite = Instante::ahora().mas(Duracion::desde_s(plazo_s));
        while Instante::ahora() < limite {
            while let Some(aviso) = avisos.leer().map_err(falla)? {
                match aviso {
                    Aviso::Pregunta(d, p) if de.is_none_or(|x| x == d) => self.contestar_bt(es, b, d, &p)?,
                    Aviso::Emparejado(d, t) if de.is_none_or(|x| x == d) => {
                        return if t.is_empty() { Ok(d) } else { Err(format!("no se emparejó: {t}")) };
                    }
                    Aviso::Texto(t) => self.linea(es, &t),
                    _ => {}
                }
            }
            self.paso_bt()?;
        }
        Err(String::from("pasó el plazo sin que se emparejara"))
    }

    fn contestar_bt(&mut self, es: &mut Es, b: &Cliente, d: Direccion, p: &Pregunta) -> Hecho {
        let (texto, espera) = presentacion::pregunta(p);
        if !espera {
            self.linea(es, &format!("{d}: {texto}"));
            return Ok(());
        }
        let r = match p {
            Pregunta::PedirClave => {
                let v = self.consola.preguntar(&format!("{d}: {texto}: "))?;
                v.parse().ok().filter(|n| *n <= 999_999).map_or(Respuesta::No, Respuesta::Clave)
            }
            Pregunta::PedirPin => {
                let v = self.consola.preguntar(&format!("{d}: {texto}: "))?;
                if v.is_empty() || v.len() > 16 { Respuesta::No } else { Respuesta::Pin(v.into_bytes()) }
            }
            _ => {
                let v = self.consola.preguntar(&format!("{d}: {texto} (si/no): "))?;
                if v == "si" || v == "sí" || v == "s" { Respuesta::Si } else { Respuesta::No }
            }
        };
        b.responder(d, &r).map_err(falla)
    }

    /// Pide algo a `objetos` y sigue el trabajo hasta que termine. Con ctrl+C se
    /// cancela. `al_cortar` es lo que se manda entonces.
    fn trabajo(&mut self, es: &mut Es, b: &Cliente, d: Direccion, pedido: Vec<u8>, al_cortar: u8) -> Hecho {
        // Una conexión propia con `archivos`, con la credencial de quien pide.
        let archivos = self.fs();
        let (credencial, _) = archivos.credencial().map_err(|e| format!("credencial de archivos: {e}"))?;
        let otra = archivos.crear_conexion(&credencial, 0).map_err(|e| format!("otra conexión con archivos: {e}"))?;
        let canal: &Canal = otra.canal();
        b.perfil_con(objetos::PERFIL, d, &pedido, Some(canal)).map_err(falla)?;
        let mut visto = String::new();
        loop {
            let r = b.perfil(objetos::PERFIL, d, &objetos::pedido(op::ESTADO, &[])).map_err(falla)?;
            let e = Estado::leer(&r).ok_or("el estado del trabajo no se entiende")?;
            if e.texto != visto {
                if !e.texto.is_empty() {
                    self.linea(es, &e.texto);
                }
                visto = e.texto;
            }
            if !e.ocupado {
                return Ok(());
            }
            if let Err(t) = self.paso_bt() {
                b.perfil(objetos::PERFIL, d, &objetos::pedido(al_cortar, &[])).map_err(falla)?;
                return Err(t);
            }
        }
    }

    pub fn orden_bluetooth(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args[..] {
            ["encender"] => return self.ajustar("bluetooth.encendido", "si"),
            ["apagar"] => return self.ajustar("bluetooth.encendido", "no"),
            ["visible", v @ ("si" | "no")] => return self.ajustar("bluetooth.visible", v),
            ["nombre", n] => return self.ajustar("bluetooth.nombre", n),
            _ => {}
        }
        let b = self.bt()?;
        match args[..] {
            [] | ["estado"] => {
                let e = b.estado().map_err(falla)?;
                let si = |x| if x { "sí" } else { "no" };
                if !e.listo {
                    let motivo = if e.problema.is_empty() { "sin adaptador o apagado" } else { &e.problema };
                    self.linea(es, &format!("bluetooth: no está listo: {motivo}"));
                } else {
                    self.linea(es, &format!("adaptador: {} «{}» {}", e.direccion, e.nombre, e.chip));
                }
                self.linea(es, &format!("encendido: {}, visible: {}, buscando: {}", si(e.encendido), si(e.visible), si(e.buscando)));
                let lista = b.aparatos().map_err(falla)?;
                for a in lista.iter().filter(|a| a.conectado) {
                    self.linea(es, &format!("  {}: {}", presentacion::nombre(a), presentacion::situacion(a)));
                }
            }
            ["buscar"] | ["buscar", _] => {
                let s = match args.get(1) {
                    Some(t) => t.parse().ok().filter(|s| (1..=300).contains(s)).ok_or("los segundos van de 1 a 300")?,
                    None => BUSQUEDA_S,
                };
                b.buscar(true).map_err(falla)?;
                self.linea(es, &format!("buscando {s} s (ctrl+C termina antes)…"));
                let limite = Instante::ahora().mas(Duracion::desde_s(s));
                while Instante::ahora() < limite && self.paso_bt().is_ok() {}
                b.buscar(false).map_err(falla)?;
                let lista = b.aparatos().map_err(falla)?;
                self.lista_bt(es, &lista);
            }
            ["aparatos"] | ["lista"] => {
                let lista = b.aparatos().map_err(falla)?;
                self.lista_bt(es, &lista);
            }
            ["bateria"] | ["batería"] => {
                let lista = b.aparatos().map_err(falla)?;
                let con: Vec<&Aparato> = lista.iter().filter(|a| !presentacion::bateria(a).is_empty()).collect();
                if con.is_empty() {
                    self.linea(es, "ningún aparato conectado dice su batería");
                }
                for a in con {
                    self.linea(es, &format!("{}: {}", presentacion::nombre(a), presentacion::bateria(a)));
                }
            }
            ["emparejar", que] => {
                let a = self.elegido(&b, que)?;
                let avisos = b.suscribir(Capacidad::TecladoYPantalla).map_err(falla)?;
                b.emparejar(a.direccion).map_err(falla)?;
                self.linea(es, &format!("emparejando con {}…", presentacion::nombre(&a)));
                let d = self.atender_emparejamiento(es, &b, &avisos, Some(a.direccion), PLAZO_EMPAREJAR_S)?;
                b.confiar(d, true).map_err(falla)?;
                self.linea(es, "emparejado y de confianza");
            }
            ["esperar"] => {
                let antes = b.estado().map_err(falla)?.visible;
                let avisos = b.suscribir(Capacidad::TecladoYPantalla).map_err(falla)?;
                b.visible(true).map_err(falla)?;
                self.linea(es, &format!("visible {PLAZO_EMPAREJAR_S} s: empareje desde el otro aparato (ctrl+C termina)"));
                let r = self.atender_emparejamiento(es, &b, &avisos, None, PLAZO_EMPAREJAR_S);
                b.visible(antes).map_err(falla)?;
                let d = r?;
                b.confiar(d, true).map_err(falla)?;
                self.linea(es, &format!("{d} emparejado y de confianza"));
            }
            ["conectar", que] => {
                let a = self.elegido(&b, que)?;
                b.conectar(a.direccion).map_err(falla)?;
                self.linea(es, &format!("conectando con {}…", presentacion::nombre(&a)));
            }
            ["contestar", que] => b.perfil("audio", self.elegido(&b, que)?.direccion, b"contestar").map(drop).map_err(falla)?,
            ["colgar", que] => b.perfil("audio", self.elegido(&b, que)?.direccion, b"colgar").map(drop).map_err(falla)?,
            ["marcar", que, numero] => {
                let pedido = format!("marcar {numero}");
                b.perfil("audio", self.elegido(&b, que)?.direccion, pedido.as_bytes()).map(drop).map_err(falla)?;
            }
            ["red", que] | ["red", que, _] => {
                let pedido = args.get(2).copied().unwrap_or("conectar");
                let r = b.perfil("red", self.elegido(&b, que)?.direccion, pedido.as_bytes()).map_err(falla)?;
                self.linea(es, &String::from_utf8_lossy(&r));
            }
            // Las difusiones no son de ningún aparato.
            ["difusiones"] | ["difusion", ..] => {
                let pedido = args.get(1..).map_or_else(String::new, |r| r.join(" "));
                let ninguno = Direccion::nueva([0; 6], TipoDireccion::Bredr);
                let r = b.perfil("le-audio", ninguno, pedido.as_bytes()).map_err(falla)?;
                self.linea(es, &String::from_utf8_lossy(&r));
            }
            ["desconectar", que] => b.desconectar(self.elegido(&b, que)?.direccion).map_err(falla)?,
            ["olvidar", que] => b.olvidar(self.elegido(&b, que)?.direccion).map_err(falla)?,
            ["confiar", que] => b.confiar(self.elegido(&b, que)?.direccion, true).map_err(falla)?,
            ["desconfiar", que] => b.confiar(self.elegido(&b, que)?.direccion, false).map_err(falla)?,
            ["ver", que] => {
                let a = self.elegido(&b, que)?;
                self.linea(es, &format!("{} ({})", presentacion::nombre(&a), a.direccion));
                self.linea(es, &presentacion::situacion(&a));
                let d = b.detalle(a.direccion).map_err(falla)?;
                if !d.is_empty() {
                    self.linea(es, d.trim_end());
                }
            }
            ["enviar", que, ref archivos @ ..] if !archivos.is_empty() => {
                let d = self.elegido(&b, que)?.direccion;
                let rutas: Vec<String> = archivos.iter().map(|r| self.ruta(r)).collect();
                let textos: Vec<&str> = rutas.iter().map(String::as_str).collect();
                return self.trabajo(es, &b, d, objetos::pedido(op::ENVIAR, &textos), op::CANCELAR);
            }
            ["recibir", que] | ["recibir", que, _] => {
                let d = self.elegido(&b, que)?.direccion;
                let carpeta = self.ruta(args.get(2).copied().unwrap_or("."));
                self.linea(es, &format!("lo que ese aparato mande queda en {carpeta} (ctrl+C termina)"));
                return self.trabajo(es, &b, d, objetos::pedido(op::RECIBIR, &[&carpeta]), op::DEJAR);
            }
            ["explorar", que] | ["explorar", que, _] => {
                let d = self.elegido(&b, que)?.direccion;
                let carpeta = args.get(2).copied().unwrap_or("");
                return self.trabajo(es, &b, d, objetos::pedido(op::LISTAR, &[carpeta]), op::CANCELAR);
            }
            ["bajar", que, remoto] | ["bajar", que, remoto, _] => {
                let d = self.elegido(&b, que)?.direccion;
                let carpeta = self.ruta(args.get(3).copied().unwrap_or("."));
                return self.trabajo(es, &b, d, objetos::pedido(op::BAJAR, &[remoto, &carpeta]), op::CANCELAR);
            }
            ["subir", que, archivo] | ["subir", que, archivo, _] => {
                let d = self.elegido(&b, que)?.direccion;
                let archivo = self.ruta(archivo);
                let carpeta = args.get(3).copied().unwrap_or("");
                return self.trabajo(es, &b, d, objetos::pedido(op::SUBIR, &[&archivo, carpeta]), op::CANCELAR);
            }
            ["quitar-remoto", que, remoto] => {
                let d = self.elegido(&b, que)?.direccion;
                return self.trabajo(es, &b, d, objetos::pedido(op::BORRAR, &[remoto]), op::CANCELAR);
            }
            ["carpeta-remota", que, carpeta] => {
                let d = self.elegido(&b, que)?.direccion;
                return self.trabajo(es, &b, d, objetos::pedido(op::CARPETA, &[carpeta]), op::CANCELAR);
            }
            ["agenda", que, archivo] => {
                let d = self.elegido(&b, que)?.direccion;
                let archivo = self.ruta(archivo);
                return self.trabajo(es, &b, d, objetos::pedido(op::AGENDA, &["telecom/pb.vcf", &archivo]), op::CANCELAR);
            }
            ["mensajes", que] | ["mensajes", que, _] => {
                let d = self.elegido(&b, que)?.direccion;
                let carpeta = args.get(2).copied().unwrap_or("inbox");
                return self.trabajo(es, &b, d, objetos::pedido(op::MENSAJES, &[carpeta]), op::CANCELAR);
            }
            ["mensaje", que, id, archivo] => {
                let d = self.elegido(&b, que)?.direccion;
                let archivo = self.ruta(archivo);
                return self.trabajo(es, &b, d, objetos::pedido(op::MENSAJE, &[id, &archivo]), op::CANCELAR);
            }
            _ => return Err(String::from("ver «ayuda bluetooth»")),
        }
        Ok(())
    }
}
