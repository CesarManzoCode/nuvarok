//! Los puertos USB-C dentro del servicio `buses`: arranca el controlador de cada
//! PPM o TCPC, lo atiende, publica lo que se sabe de sus puertos y hace lo que
//! el usuario pide.
//!
//! Cada aparato tiene su hilo, con su puerto: así un plazo de Power Delivery
//! (pocos milisegundos) no depende de lo que esté haciendo el resto del
//! servicio. El hilo es el único que toca al controlador; los demás le dejan
//! mensajes y esperan la respuesta con plazo.
//!
//! Uso desde el servicio:
//! 1. `ServicioUsbc::iniciar(catalogo, aviso)`, una vez.
//! 2. Por cada aparato del ACPI o de I²C: `identidad` y `candidato`; si hay, se
//!    abre el aparato y se entrega con `agregar`.
//! 3. Al llegar la clave de `aviso`, `novedades`.
//! 4. `retirar`, `suspender`, `reanudar` y `orden_texto` cuando toque.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca as nv;
use nv::interfaz::{PLAZO_INFINITO, Paquete};
use nv::sinc::{Mutex, Semaforo};
use nv::tiempo::Duracion;
use nv::{Error, Puerto, eprintln};

use controlador::avisos::POR_APARATO;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::cargador::{self, Cargado, Modulos, Pedido};
use controlador::catalogo;
use controlador::familias::usbc::{
    Aviso, CapacidadPuerto, EstadoPuerto, Novedad, Orden, PapelDatos, PapelEnergia, Usbc,
};
use controlador::familias::Comun;
use controlador::modulo::Familia;
use controlador::{AparatoModulo, Avisos, Candidato, Causa, Con, Fallo, Identidad};

static MODULOS: Modulos = Modulos::nuevos();

/// La clave con la que se despierta al hilo de un aparato: la que sigue a las
/// de los avisos de su controlador.
const DESPERTAR: u64 = POR_APARATO as u64;
const PILA: usize = 1 << 20;
/// Lo que se espera a que un aparato conteste un pedido.
const PLAZO_PEDIDO_S: u64 = 10;
/// Sucesos sin recoger como mucho; se descartan los más viejos.
const MAX_SUCESOS: usize = 256;
/// Avisos del aparato que se guardan mientras está suspendido.
const MAX_PENDIENTES: usize = 32;
const MAX_APARATOS: usize = 32;

/// Algo que pasó en un aparato o en uno de sus puertos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suceso {
    pub aparato: String,
    /// `None` si es del aparato entero.
    pub puerto: Option<u8>,
    pub aviso: Aviso,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fase {
    Arrancando,
    EnMarcha,
    Dormido,
    /// No arrancó, dejó de responder o no se pudo reanudar.
    Fallado(String),
}

/// Lo último que se supo de un aparato.
#[derive(Clone, Debug)]
pub struct Foto {
    pub nombre: String,
    pub modulo: String,
    pub fase: Fase,
    pub puertos: Vec<(CapacidadPuerto, EstadoPuerto)>,
}

enum Trabajo {
    Ordenar(u8, Orden),
    Describir,
    Suspender,
    Reanudar,
    Retirar,
}

struct Respuesta {
    lista: Semaforo,
    valor: Mutex<Option<Result<Vec<String>, Fallo>>>,
}

impl Respuesta {
    fn dar(&self, valor: Result<Vec<String>, Fallo>) {
        *self.valor.tomar() = Some(valor);
        self.lista.liberar();
    }
}

struct Buzon {
    cola: VecDeque<(Trabajo, Arc<Respuesta>)>,
    cerrado: bool,
}

struct Aparato {
    buzon: Mutex<Buzon>,
    despertador: Mutex<Avisos>,
    foto: Mutex<Foto>,
}

impl Aparato {
    /// Deja un trabajo a su hilo y espera lo que conteste.
    fn pedir(&self, trabajo: Trabajo) -> Result<Vec<String>, Fallo> {
        let nombre = self.foto.tomar().nombre.clone();
        let respuesta = Arc::new(Respuesta { lista: Semaforo::new(0), valor: Mutex::new(None) });
        {
            let mut buzon = self.buzon.tomar();
            if buzon.cerrado {
                return Err(Fallo::ausente(&nombre));
            }
            buzon.cola.push_back((trabajo, Arc::clone(&respuesta)));
        }
        self.despertador.tomar().puerto().encolar_usuario(DESPERTAR, [0; 4]).con("despertar al hilo de USB-C")?;
        if !respuesta.lista.adquirir_durante(Duracion::desde_s(PLAZO_PEDIDO_S)) {
            return Err(Fallo::plazo(&nombre));
        }
        let valor = respuesta.valor.tomar().take();
        valor.unwrap_or_else(|| Err(Fallo::protocolo(format!("{}: el hilo contestó sin respuesta", nombre))))
    }
}

/// Lo que los hilos comparten con el servicio.
struct Salida {
    sucesos: Mutex<VecDeque<Suceso>>,
    /// A quién avisar cuando hay sucesos.
    aviso: Option<(Puerto, u64)>,
}

impl Salida {
    fn contar(&self, suceso: Suceso) {
        if let Aviso::Fallo(texto) = &suceso.aviso {
            eprintln!("{}: {}", suceso.aparato, texto);
        }
        {
            let mut sucesos = self.sucesos.tomar();
            if sucesos.len() >= MAX_SUCESOS {
                sucesos.pop_front();
            }
            sucesos.push_back(suceso);
        }
        if let Some((puerto, clave)) = &self.aviso {
            if let Err(e) = puerto.encolar_usuario(*clave, [0; 4]) {
                eprintln!("usbc: no se pudo avisar al servicio: {} ({:?})", e.nombre(), e);
            }
        }
    }

    fn novedades(&self, aparato: &str, lista: Vec<Novedad>) {
        for n in lista {
            self.contar(Suceso { aparato: String::from(aparato), puerto: Some(n.puerto), aviso: n.aviso });
        }
    }
}

pub struct ServicioUsbc {
    catalogo: Arc<catalogo::Cliente>,
    aparatos: Mutex<Vec<Arc<Aparato>>>,
    salida: Arc<Salida>,
}

/// La identidad de un aparato del ACPI para buscarle controlador: `_HID`, los
/// `_CID` y, para los descritos como `PRP0001`, sus `compatible`.
pub fn identidad(acpi: &dyn AparatoAcpi) -> Identidad {
    let mut nombres = Vec::new();
    let hid = acpi.hid();
    if !hid.is_empty() {
        nombres.push(hid);
    }
    nombres.extend(acpi.cid());
    match acpi.propiedad("compatible") {
        Ok(Some(Valor::Texto(t))) => nombres.push(t),
        Ok(Some(Valor::Paquete(partes))) => {
            nombres.extend(partes.into_iter().filter_map(|v| if let Valor::Texto(t) = v { Some(t) } else { None }));
        }
        Ok(_) => {}
        Err(f) => eprintln!("usbc: leer «compatible» de {}: {}", acpi.ruta(), f.texto),
    }
    let vistas: Vec<&str> = nombres.iter().map(String::as_str).collect();
    Identidad::acpi(&vistas)
}

impl ServicioUsbc {
    /// `aviso`: puerto del servicio y clave que llega cuando hay sucesos.
    pub fn iniciar(catalogo: Arc<catalogo::Cliente>, aviso: Option<(&Puerto, u64)>) -> Result<ServicioUsbc, Fallo> {
        let aviso = match aviso {
            Some((puerto, clave)) => {
                let copia = puerto.duplicar_igual().con("ManijaDuplicar del puerto de buses")?;
                Some((Puerto::desde_manija(copia), clave))
            }
            None => None,
        };
        Ok(ServicioUsbc {
            catalogo,
            aparatos: Mutex::new(Vec::new()),
            salida: Arc::new(Salida { sucesos: Mutex::new(VecDeque::new()), aviso }),
        })
    }

    /// El mejor módulo de esta familia para `identidad`, si hay alguno.
    pub fn candidato(&self, identidad: &Identidad) -> Result<Option<Candidato>, Fallo> {
        let candidatos = self.catalogo.candidatos(identidad)?;
        Ok(candidatos.into_iter().find(|c| c.familia == <Usbc as Familia>::NOMBRE))
    }

    /// Arranca el controlador de un aparato en su hilo. Vuelve enseguida: cómo
    /// le fue se cuenta con un suceso.
    pub fn agregar(
        &self,
        nombre: &str,
        candidato: Candidato,
        identidad: Identidad,
        aparato: AparatoModulo,
    ) -> Result<(), Fallo> {
        let puerto = Puerto::crear().map_err(|e| Fallo::sistema("PuertoCrear para un aparato USB-C", e))?;
        let avisos = Avisos::nuevos(&puerto, 0)?;
        let entrada = Arc::new(Aparato {
            buzon: Mutex::new(Buzon { cola: VecDeque::new(), cerrado: false }),
            despertador: Mutex::new(avisos.duplicar()?),
            foto: Mutex::new(Foto {
                nombre: String::from(nombre),
                modulo: candidato.modulo.clone(),
                fase: Fase::Arrancando,
                puertos: Vec::new(),
            }),
        });
        let pedido = Pedido { nombre: String::from(nombre), candidato, identidad, aparato, avisos };
        let mut aparatos = self.aparatos.tomar();
        // Uno que falló deja su lugar al que vuelve con el mismo nombre.
        aparatos.retain(|a| {
            let foto = a.foto.tomar();
            foto.nombre != nombre || !matches!(foto.fase, Fase::Fallado(_))
        });
        if aparatos.iter().any(|a| a.foto.tomar().nombre == nombre) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el aparato «{}» ya está en marcha", nombre)));
        }
        if aparatos.len() >= MAX_APARATOS {
            return Err(Fallo::nuevo(Causa::Lleno, format!("ya hay {} aparatos USB-C", MAX_APARATOS)));
        }
        let catalogo = Arc::clone(&self.catalogo);
        let salida = Arc::clone(&self.salida);
        let suyo = Arc::clone(&entrada);
        let cuerpo = move || {
            atender(&suyo, &salida, catalogo, puerto, pedido);
            cerrar(&suyo);
            0
        };
        nv::hilo::crear(&format!("usbc {}", nombre), PILA, Box::new(cuerpo))
            .map(drop)
            .con("crear el hilo de un aparato USB-C")?;
        aparatos.push(entrada);
        Ok(())
    }

    fn buscar(&self, nombre: &str) -> Result<Arc<Aparato>, Fallo> {
        self.aparatos
            .tomar()
            .iter()
            .find(|a| a.foto.tomar().nombre == nombre)
            .cloned()
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay un aparato USB-C «{}»", nombre)))
    }

    fn todos(&self) -> Vec<Arc<Aparato>> {
        self.aparatos.tomar().clone()
    }

    /// El aparato se quitó (o el servicio lo suelta).
    pub fn retirar(&self, nombre: &str) -> Result<(), Fallo> {
        let aparato = self.buscar(nombre)?;
        self.aparatos.tomar().retain(|a| !Arc::ptr_eq(a, &aparato));
        match aparato.pedir(Trabajo::Retirar) {
            // Su hilo ya había terminado.
            Err(f) if f.causa == Causa::Ausente => Ok(()),
            otro => otro.map(drop),
        }
    }

    pub fn lista(&self) -> Vec<Foto> {
        self.todos().iter().map(|a| a.foto.tomar().clone()).collect()
    }

    pub fn novedades(&self) -> Vec<Suceso> {
        self.salida.sucesos.tomar().drain(..).collect()
    }

    pub fn ordenar(&self, nombre: &str, puerto: u8, orden: Orden) -> Result<(), Fallo> {
        self.buscar(nombre)?.pedir(Trabajo::Ordenar(puerto, orden)).map(drop)
    }

    /// Todo lo que el controlador sabe del aparato y lo que hizo al arrancar.
    pub fn describir(&self, nombre: &str) -> Result<Vec<String>, Fallo> {
        self.buscar(nombre)?.pedir(Trabajo::Describir)
    }

    pub fn suspender(&self) -> Vec<String> {
        let mut notas = Vec::new();
        for aparato in self.todos() {
            let nombre = aparato.foto.tomar().nombre.clone();
            match aparato.pedir(Trabajo::Suspender) {
                Ok(lineas) => notas.extend(lineas.into_iter().map(|l| format!("{}: {}", nombre, l))),
                Err(f) => notas.push(format!("{}: {}", nombre, f.texto)),
            }
        }
        notas
    }

    /// Devuelve los que no se pudieron reanudar: el servicio los retira y los
    /// vuelve a agregar.
    pub fn reanudar(&self) -> Vec<(String, Fallo)> {
        let mut fallados = Vec::new();
        for aparato in self.todos() {
            if let Err(f) = aparato.pedir(Trabajo::Reanudar) {
                let nombre = aparato.foto.tomar().nombre.clone();
                fallados.push((nombre, f));
            }
        }
        fallados
    }

    /// Las órdenes del usuario en texto; `ayuda` las lista.
    pub fn orden_texto(&self, linea: &str) -> String {
        match self.interpretar(linea) {
            Ok(texto) => texto,
            Err(f) => format!("error: {}", f.texto),
        }
    }

    fn interpretar(&self, linea: &str) -> Result<String, Fallo> {
        let mut palabras = linea.split_whitespace();
        let verbo = palabras.next().unwrap_or("lista");
        let resto: Vec<&str> = palabras.collect();
        match verbo {
            "ayuda" => Ok(AYUDA.to_string()),
            "lista" => Ok(self.texto_lista()),
            "ver" => {
                let nombre = argumento(&resto, 0, "aparato")?;
                let foto = self.buscar(nombre)?.foto.tomar().clone();
                let solo = match resto.get(1) {
                    Some(t) => Some(numero(t)?),
                    None => None,
                };
                Ok(texto_detalle(&foto, solo))
            }
            "describir" => Ok(self.describir(argumento(&resto, 0, "aparato")?)?.join("\n")),
            "datos" | "energia" | "vconn" | "modo" | "reiniciar" | "renegociar" | "potencia" => {
                let nombre = argumento(&resto, 0, "aparato")?;
                let puerto = u8::try_from(numero(argumento(&resto, 1, "puerto")?)?)
                    .map_err(|_| mal("el puerto pasa de 255"))?;
                let orden = self.leer_orden(verbo, nombre, puerto, resto.get(2..).unwrap_or(&[]))?;
                self.ordenar(nombre, puerto, orden)?;
                Ok(String::from("pedido; el resultado llega como suceso"))
            }
            otro => Err(mal(&format!("no conozco «{}»; pruebe «ayuda»", otro))),
        }
    }

    fn leer_orden(&self, verbo: &str, nombre: &str, puerto: u8, args: &[&str]) -> Result<Orden, Fallo> {
        match verbo {
            "datos" => match argumento(args, 0, "anfitrion|dispositivo")? {
                "anfitrion" => Ok(Orden::Datos(PapelDatos::Anfitrion)),
                "dispositivo" => Ok(Orden::Datos(PapelDatos::Dispositivo)),
                _ => Err(mal("el papel de datos es «anfitrion» o «dispositivo»")),
            },
            "energia" => match argumento(args, 0, "fuente|sumidero")? {
                "fuente" => Ok(Orden::Energia(PapelEnergia::Fuente)),
                "sumidero" => Ok(Orden::Energia(PapelEnergia::Sumidero)),
                _ => Err(mal("el papel de energía es «fuente» o «sumidero»")),
            },
            "vconn" => match argumento(args, 0, "si|no")? {
                "si" => Ok(Orden::Vconn(true)),
                "no" => Ok(Orden::Vconn(false)),
                _ => Err(mal("vconn es «si» o «no»")),
            },
            "modo" => {
                let que = argumento(args, 0, "entrar|salir")?;
                let svid = hexadecimal(argumento(args, 1, "svid")?)?;
                match que {
                    "salir" => Ok(Orden::SalirModo { svid }),
                    "entrar" => {
                        let posicion = match args.get(2) {
                            Some(t) => u8::try_from(numero(t)?).map_err(|_| mal("la posición pasa de 255"))?,
                            // La primera que el socio anunció para ese SVID.
                            None => self
                                .buscar(nombre)?
                                .foto
                                .tomar()
                                .puertos
                                .get(usize::from(puerto))
                                .and_then(|(_, e)| e.modos.iter().find(|m| m.svid == svid))
                                .map_or(1, |m| m.posicion),
                        };
                        Ok(Orden::EntrarModo { svid, posicion })
                    }
                    _ => Err(mal("modo es «entrar» o «salir»")),
                }
            }
            "reiniciar" => match args.first() {
                None => Ok(Orden::Reiniciar { duro: false }),
                Some(&"duro") => Ok(Orden::Reiniciar { duro: true }),
                Some(_) => Err(mal("reiniciar admite solo «duro»")),
            },
            "renegociar" => {
                let mv_maximo = match args.first() {
                    Some(t) => numero(t)?,
                    None => 0,
                };
                Ok(Orden::Renegociar { mv_maximo })
            }
            "potencia" => {
                let mw_maximo = match args.first() {
                    Some(t) => numero(t)?,
                    None => 0,
                };
                Ok(Orden::Potencia { mw_maximo })
            }
            otro => Err(mal(&format!("«{}» no es una orden de puerto", otro))),
        }
    }

    fn texto_lista(&self) -> String {
        let fotos = self.lista();
        if fotos.is_empty() {
            return String::from("no hay controladores de USB-C");
        }
        let mut s = String::new();
        for f in &fotos {
            let _ = writeln!(s, "{} (módulo {}): {}", f.nombre, f.modulo, texto_fase(&f.fase));
            for (n, (_, e)) in f.puertos.iter().enumerate() {
                if e.conectado {
                    let _ = writeln!(s, "  puerto {}: {:?}, datos {:?}, energía {:?}{}", n, e.socio, e.datos, e.energia, texto_potencia(e));
                } else {
                    let _ = writeln!(s, "  puerto {}: libre", n);
                }
            }
        }
        s
    }
}

const AYUDA: &str = "usbc lista
usbc ver <aparato> [puerto]
usbc describir <aparato>
usbc datos <aparato> <puerto> anfitrion|dispositivo
usbc energia <aparato> <puerto> fuente|sumidero
usbc vconn <aparato> <puerto> si|no
usbc modo <aparato> <puerto> entrar <svid en hexadecimal> [posición]
usbc modo <aparato> <puerto> salir <svid en hexadecimal>
usbc reiniciar <aparato> <puerto> [duro]
usbc renegociar <aparato> <puerto> [milivoltios como mucho]
usbc potencia <aparato> <puerto> [milivatios como mucho]
Los puertos se cuentan desde 0.";

fn mal(texto: &str) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

fn argumento<'a>(args: &[&'a str], n: usize, que: &str) -> Result<&'a str, Fallo> {
    args.get(n).copied().ok_or_else(|| mal(&format!("falta {}", que)))
}

fn numero(texto: &str) -> Result<u32, Fallo> {
    texto.parse().map_err(|_| mal(&format!("«{}» no es un número", texto)))
}

fn hexadecimal(texto: &str) -> Result<u16, Fallo> {
    let limpio = texto.strip_prefix("0x").unwrap_or(texto);
    u16::from_str_radix(limpio, 16).map_err(|_| mal(&format!("«{}» no es un SVID en hexadecimal", texto)))
}

fn texto_fase(fase: &Fase) -> &str {
    match fase {
        Fase::Arrancando => "arrancando",
        Fase::EnMarcha => "en marcha",
        Fase::Dormido => "suspendido",
        Fase::Fallado(texto) => texto,
    }
}

fn texto_potencia(e: &EstadoPuerto) -> String {
    match e.contrato {
        Some(c) if c.mv != 0 => format!(", {} mV {} mA ({:?})", c.mv, c.ma, c.clase),
        Some(c) => format!(", {} mA ({:?})", c.ma, c.clase),
        None => String::new(),
    }
}

fn texto_detalle(foto: &Foto, solo: Option<u32>) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "{} (módulo {}): {}", foto.nombre, foto.modulo, texto_fase(&foto.fase));
    for (n, (capacidad, estado)) in foto.puertos.iter().enumerate() {
        if solo.is_some_and(|p| p as usize != n) {
            continue;
        }
        let _ = writeln!(s, "puerto {}\n  capacidad: {:?}\n  estado: {:#?}", n, capacidad, estado);
    }
    s
}

/// Copia a la foto lo que el controlador sabe de sus puertos.
fn publicar(aparato: &Aparato, control: &Cargado<Usbc>, fase: Fase) {
    let puertos = (0..control.puertos())
        .map(|p| (control.capacidad(p).unwrap_or_default(), control.estado(p).unwrap_or_default()))
        .collect();
    let mut foto = aparato.foto.tomar();
    foto.puertos = puertos;
    foto.fase = fase;
}

fn fallar(aparato: &Aparato, salida: &Salida, texto: String) {
    let nombre = {
        let mut foto = aparato.foto.tomar();
        foto.fase = Fase::Fallado(texto.clone());
        foto.puertos.clear();
        foto.nombre.clone()
    };
    salida.contar(Suceso { aparato: nombre, puerto: None, aviso: Aviso::Fallo(texto) });
}

/// Contesta lo que quedó sin hacer y no deja entrar más.
fn cerrar(aparato: &Aparato) {
    let nombre = aparato.foto.tomar().nombre.clone();
    let quedan: Vec<_> = {
        let mut buzon = aparato.buzon.tomar();
        buzon.cerrado = true;
        buzon.cola.drain(..).collect()
    };
    for (trabajo, respuesta) in quedan {
        respuesta.dar(match trabajo {
            Trabajo::Retirar => Ok(Vec::new()),
            _ => Err(Fallo::ausente(&nombre)),
        });
    }
}

/// El hilo de un aparato: lo arranca y lo atiende hasta que se quita o falla.
fn atender(aparato: &Aparato, salida: &Salida, catalogo: Arc<catalogo::Cliente>, puerto: Puerto, pedido: Pedido) {
    let nombre = pedido.nombre.clone();
    let mut control = match cargador::arrancar::<Usbc>(catalogo, &MODULOS, pedido) {
        Ok(c) => c,
        Err(f) => return fallar(aparato, salida, format!("no arrancó: {}", f.texto)),
    };
    publicar(aparato, &control, Fase::EnMarcha);
    salida.contar(Suceso { aparato: nombre.clone(), puerto: None, aviso: Aviso::Cambio });

    let mut dormido = false;
    // Lo que llegó mientras dormía: una interrupción sin atender no vuelve a
    // disparar.
    let mut pendientes: Vec<Paquete> = Vec::new();
    loop {
        let plazo = if dormido { None } else { control.proximo_plazo() };
        match puerto.esperar_uno(plazo.unwrap_or(PLAZO_INFINITO)) {
            Ok(p) if p.clave < DESPERTAR => {
                if dormido {
                    if pendientes.len() < MAX_PENDIENTES {
                        pendientes.push(p);
                    }
                } else {
                    let lista = control.atender(p.clave as u32, &p);
                    salida.novedades(&nombre, lista);
                }
            }
            Ok(_) => {}
            Err(Error::PlazoVencido | Error::Interrumpido) => {}
            Err(e) => {
                return fallar(aparato, salida, format!("falló la espera de sus avisos: {} ({:?})", e.nombre(), e));
            }
        }

        loop {
            // El candado se suelta antes de hacer el trabajo.
            let siguiente = aparato.buzon.tomar().cola.pop_front();
            let Some((trabajo, respuesta)) = siguiente else {
                break;
            };
            match trabajo {
                Trabajo::Ordenar(p, orden) => {
                    if dormido {
                        respuesta.dar(Err(Fallo::nuevo(Causa::Suspendido, format!("{}: está suspendido", nombre))));
                        continue;
                    }
                    match control.ordenar(p, orden) {
                        Ok(lista) => {
                            salida.novedades(&nombre, lista);
                            publicar(aparato, &control, Fase::EnMarcha);
                            respuesta.dar(Ok(Vec::new()));
                        }
                        Err(f) => respuesta.dar(Err(f)),
                    }
                }
                Trabajo::Describir => {
                    let mut lineas = Vec::new();
                    lineas.push(control.describir());
                    lineas.extend(control.diario());
                    respuesta.dar(Ok(lineas));
                }
                Trabajo::Suspender => {
                    let notas = if dormido { Vec::new() } else { control.suspender() };
                    dormido = true;
                    publicar(aparato, &control, Fase::Dormido);
                    respuesta.dar(Ok(notas));
                }
                Trabajo::Reanudar => {
                    if !dormido {
                        respuesta.dar(Ok(Vec::new()));
                        continue;
                    }
                    match control.reanudar() {
                        Ok(r) => {
                            dormido = false;
                            for p in pendientes.drain(..) {
                                let lista = control.atender(p.clave as u32, &p);
                                salida.novedades(&nombre, lista);
                            }
                            publicar(aparato, &control, Fase::EnMarcha);
                            respuesta.dar(Ok(r.notas));
                        }
                        Err(f) => {
                            fallar(aparato, salida, format!("no se pudo reanudar: {}", f.texto));
                            respuesta.dar(Err(f));
                            return;
                        }
                    }
                }
                Trabajo::Retirar => {
                    if !dormido && !control.ausente() {
                        // Deja el puerto quieto antes de soltarlo.
                        control.suspender();
                    }
                    respuesta.dar(Ok(Vec::new()));
                    return;
                }
            }
        }

        if !dormido {
            // Con muchos avisos seguidos la espera nunca vence.
            if control.proximo_plazo().is_some_and(|p| p <= nv::tiempo::monotonico()) {
                let lista = control.vencer();
                salida.novedades(&nombre, lista);
            }
            publicar(aparato, &control, Fase::EnMarcha);
            if control.ausente() {
                return fallar(aparato, salida, String::from("el aparato dejó de responder"));
            }
        }
    }
}
