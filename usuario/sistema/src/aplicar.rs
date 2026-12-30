//! Aplica las claves de la configuración que son de la máquina, al arrancar y
//! en cada cambio. Corre en su propio hilo: un servicio que tarde o no conteste
//! no detiene la consola. Las de `escritorio`, `colores`, `atajos`, `raton` y
//! `pantalla` las aplica el escritorio; `hora.zona`, quien muestra la hora.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::llamadas::variable_efi;
use comun::medicion::{CARPETA, VARIABLE, VARIABLE_GUID, grabador};
use controlador::familias::video::Ventilacion;
use entorno::codec::Escritor;
use entorno::configuracion::Configuracion;
use entorno::grafica::Ventilador;
use nv::interfaz::{PLAZO_INFINITO, TipoRecurso, papel};
use nv::canal::Adjunto;
use nv::lanzar::{Archivo, Entrega};
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Grupo, Memoria, Proceso, Recurso};
use politica_energia::protocolo::{accion, clave, perfil};
use video::protocolo::varias::AjustesGrafica;

use crate::base::{self, Base};
use crate::perro::Perro;
use crate::plataforma_teclas::Compartido;

/// Lo que este hilo le manda al principal: textos `que`, `valor`.
pub const PROBLEMA: &str = "problema";
pub const NOMBRE: &str = "sistema.nombre";
/// Todas las claves `teclado.*`, un `clave=valor` por renglón.
pub const TECLADO: &str = "teclado";

/// Cuánto se espera a que `inicio` busque la USB o guarde lo último que midió.
pub const PLAZO_MEDICION: Duracion = Duracion::desde_s(90);
/// La última imagen que pidió, con la opción `medir`, dejar encendida la medición. Se le
/// hace caso una vez: si después se apaga, apagada se queda.
const PEDIDA_POR: &str = "/sistema/mediciones/pedida";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Grupos {
    Nombre,
    Teclado,
    Energia,
    Hora,
    Red,
    Sonido,
    Bluetooth,
    Memoria,
    Cuentas,
    Wifi,
    Modem,
    Camaras,
    Graficas,
    Medicion,
}

const TODOS: [Grupos; 14] = [
    Grupos::Nombre,
    Grupos::Teclado,
    Grupos::Energia,
    Grupos::Hora,
    Grupos::Red,
    Grupos::Sonido,
    Grupos::Bluetooth,
    Grupos::Memoria,
    Grupos::Cuentas,
    Grupos::Wifi,
    Grupos::Modem,
    Grupos::Camaras,
    Grupos::Graficas,
    // La última: puede tardar en encontrar dónde guardar.
    Grupos::Medicion,
];

fn grupo_de(clave: &str) -> Option<Grupos> {
    Some(match clave.split('.').next()? {
        "sistema" => Grupos::Nombre,
        "teclado" => Grupos::Teclado,
        "energia" => Grupos::Energia,
        "hora" => Grupos::Hora,
        "red" => Grupos::Red,
        "sonido" => Grupos::Sonido,
        "bluetooth" => Grupos::Bluetooth,
        "memoria" => Grupos::Memoria,
        "cuentas" => Grupos::Cuentas,
        "wifi" => Grupos::Wifi,
        "modem" => Grupos::Modem,
        "camara" | "television" => Grupos::Camaras,
        "grafica" => Grupos::Graficas,
        "medicion" => Grupos::Medicion,
        _ => return None,
    })
}

/// Con qué lanzar el servicio de memoria comprimida y el que corre.
struct Respaldo {
    programa: Memoria,
    grupo: Grupo,
    raiz: Recurso,
    corriendo: Option<(respaldo::Cliente, u32, Proceso)>,
}

/// Quien graba las mediciones y lo que se le entrega la primera vez.
pub struct Medicion {
    grabador: Canal,
    raiz: Option<Recurso>,
    archivos: archivos::Cliente,
    /// Con instalación: la conexión con la que guarda.
    disco: Option<Canal>,
    instalada: bool,
    preguntada: bool,
    perro: Perro,
    equipo: Compartido,
}

impl Medicion {
    /// `disco` si hay dónde guardar en él.
    pub fn nueva(base: &Base, archivos: archivos::Cliente, disco: Option<Canal>, perro: Perro, equipo: Compartido) -> Option<Medicion> {
        let grabador = Canal::desde_manija(base.medicion.as_ref()?.duplicar_igual().ok()?);
        let raiz = base.raiz.as_ref().and_then(|r| r.duplicar_igual().ok()).map(Recurso::desde_manija);
        Some(Medicion { grabador, raiz, archivos, instalada: disco.is_some(), disco, preguntada: false, perro, equipo })
    }

    fn pedir(&self, cuerpo: &Escritor, adjuntas: &[Adjunto<'_>]) -> Result<String, String> {
        let r = self
            .grabador
            .llamar_con_manijas(&cuerpo.0, adjuntas, plazo_en(PLAZO_MEDICION))
            .map_err(|e| format!("medicion.*: inicio no contesta: {} ({:?})", e.nombre(), e))?;
        Ok(String::from_utf8_lossy(&r.datos).into_owned())
    }

    /// Le deja dicho al cargador si el arranque siguiente se mide desde el principio.
    fn recordar(&self, activa: bool) -> Result<(), String> {
        let Some(raiz) = self.raiz.as_ref().filter(|_| self.instalada) else { return Ok(()) };
        let puesta = raiz.variable_efi_leer(VARIABLE, &VARIABLE_GUID).is_ok();
        let hecho = match (activa, puesta) {
            (true, false) => raiz.variable_efi_escribir(VARIABLE, &VARIABLE_GUID, variable_efi::COMUN, &[1]),
            (false, true) => raiz.variable_efi_borrar(VARIABLE, &VARIABLE_GUID),
            _ => Ok(()),
        };
        hecho.map_err(|e| format!("medicion.activa: el firmware no lo recordó, así que el arranque no se medirá desde el principio: {} ({:?})", e.nombre(), e))
    }
}

pub struct Aplicador {
    configuracion: Configuracion,
    energia: Option<politica_energia::Cliente>,
    hora: Option<hora::Cliente>,
    red: Option<red::Cliente>,
    /// La interfaz a la que `red.direccion` le puso una fija.
    fijada: Option<u32>,
    wifi: Option<wifi::Cliente>,
    modem: Option<modem::mando::Cliente>,
    /// La primera conexión con `camara`: la propia se pide solo si hay algo que
    /// decirle, porque pedirla lo arranca.
    camara: Option<camara::Cliente>,
    camara_propia: Option<camara::Cliente>,
    sonido: Option<sonido::Cliente>,
    bluetooth: Option<bluetooth::Cliente>,
    /// Con mando: es por donde se fija la energía de las gráficas.
    video: Option<video::cliente::Cliente>,
    /// Si la configuración ya fijó algo de las gráficas: entonces volver a
    /// fábrica también hay que decirlo.
    graficas_fijadas: bool,
    /// Sesión del dueño, para la política de las cuentas.
    usuarios: Option<usuarios::Cliente>,
    respaldo: Option<Respaldo>,
    medicion: Option<Medicion>,
    avisos: Canal,
}

impl Aplicador {
    /// Toma conexiones propias con cada servicio. `avisos` es por donde habla
    /// con el hilo principal.
    pub fn nuevo(base: &Base, configuracion: Configuracion, usuarios: Option<usuarios::Cliente>, medicion: Option<Medicion>, avisos: Canal) -> Aplicador {
        let respaldo = (|| {
            let p = base.programa(respaldo::NOMBRE_ARCHIVO)?;
            Some(Respaldo {
                programa: Memoria::desde_manija(p.memoria.duplicar_igual().ok()?),
                grupo: base.grupo_hijo().ok()?,
                raiz: Recurso::desde_manija(base.raiz.as_ref()?.duplicar_igual().ok()?),
                corriendo: None,
            })
        })();
        Aplicador {
            configuracion,
            energia: base.energia.as_ref().and_then(|c| c.conectar().ok()),
            hora: base.hora.as_ref().and_then(|c| c.conectar_canal().ok()).map(hora::Cliente::nuevo),
            red: base.red.as_ref().and_then(|c| c.conectar_canal().ok()).map(red::Cliente::nuevo),
            fijada: None,
            wifi: base.wifi.as_ref().and_then(|c| c.conectar_canal().ok()).map(wifi::Cliente::nuevo),
            modem: base.buses.as_ref().and_then(|b| modem::mando::desde_buses(b, None).ok()).map(modem::mando::Cliente::nuevo),
            camara: base.camara.as_ref().and_then(|c| c.duplicar_igual().ok()).map(|m| camara::Cliente::nuevo(Canal::desde_manija(m))),
            camara_propia: None,
            sonido: base.sonido.as_ref().and_then(|c| c.conectar().ok()),
            bluetooth: base.bluetooth.as_ref().and_then(|c| c.conectar_otro().ok()),
            video: base.video.as_ref().and_then(|c| c.conectar_con_mando().ok()),
            graficas_fijadas: false,
            usuarios,
            respaldo,
            medicion,
            avisos,
        }
    }

    /// Termina cuando `configuracion` se cierra.
    pub fn correr(mut self) -> i64 {
        let cambios = match self.configuracion.suscribir() {
            Ok(c) => Some(c),
            Err(f) => {
                self.problema(&format!("no se pueden seguir los cambios de la configuración: {}", f));
                None
            }
        };
        for g in TODOS {
            self.aplicar_y_decir(g);
        }
        if let Some(cambios) = cambios {
            while let Ok(claves) = cambios.esperar(PLAZO_INFINITO) {
                let mut grupos: Vec<Grupos> = claves.iter().filter_map(|c| grupo_de(c)).collect();
                // Sin nombre propio, Bluetooth usa el del sistema.
                if grupos.contains(&Grupos::Nombre) {
                    grupos.push(Grupos::Bluetooth);
                }
                for g in TODOS {
                    if grupos.contains(&g) {
                        self.aplicar_y_decir(g);
                    }
                }
            }
        }
        if let Err(t) = self.quitar_respaldo() {
            self.problema(&t);
        }
        0
    }

    fn decir(&self, que: &str, valor: &str) {
        let mut e = Escritor::default();
        e.texto(que).texto(valor);
        // Corre en su hilo: puede esperar. Si el principal ya no escucha, no hay
        // a quién decirlo.
        let _ = self.avisos.escribir_esperando(&e.0, PLAZO_INFINITO);
    }

    fn problema(&self, texto: &str) {
        self.decir(PROBLEMA, texto);
    }

    fn aplicar_y_decir(&mut self, g: Grupos) {
        let hecho = match g {
            Grupos::Nombre => self.leer(NOMBRE).map(|v| self.decir(NOMBRE, &v)),
            Grupos::Teclado => self.teclado(),
            Grupos::Energia => self.energia(),
            Grupos::Hora => self.hora(),
            Grupos::Red => self.red(),
            Grupos::Sonido => self.sonido(),
            Grupos::Bluetooth => self.bluetooth(),
            Grupos::Memoria => self.memoria(),
            Grupos::Cuentas => self.cuentas(),
            Grupos::Wifi => self.wifi(),
            Grupos::Modem => self.modem(),
            Grupos::Camaras => self.camaras(),
            Grupos::Graficas => self.graficas(),
            Grupos::Medicion => self.medicion(),
        };
        if let Err(t) = hecho {
            self.problema(&t);
        }
    }

    fn leer(&self, clave: &str) -> Result<String, String> {
        self.configuracion.leer(clave).map_err(|f| format!("leer {}: {}", clave, f))
    }

    fn teclado(&self) -> Result<(), String> {
        let mut texto = String::new();
        for clave in teclado::opciones::CLAVES {
            let v = self.leer(clave)?;
            texto.push_str(&format!("{}={}\n", clave, v));
        }
        self.decir(TECLADO, &texto);
        Ok(())
    }

    fn entero(&self, clave: &str) -> Result<u64, String> {
        let v = self.leer(clave)?;
        v.parse().map_err(|_| format!("{} vale «{}», que no es un número", clave, v))
    }

    /// `grafica.*`. Con todo de fábrica y sin nada fijado antes no se le dice
    /// nada al servicio de video.
    fn graficas(&mut self) -> Result<(), String> {
        let malo = |clave: &str, v: &str| format!("{} vale «{}», que no se entiende", clave, v);
        let v = self.leer("grafica.ventilador")?;
        let ventilador = match entorno::grafica::ventilador(&v).ok_or_else(|| malo("grafica.ventilador", &v))? {
            Ventilador::Automatico => Ventilacion::Automatica,
            Ventilador::Fijo(porciento) => Ventilacion::Fija { porciento },
            Ventilador::Curva(puntos) => Ventilacion::Curva(puntos.into_iter().map(|(g, p)| (g as i32 * 1000, p)).collect()),
        };
        let v = self.leer("grafica.potencia")?;
        let potencia = entorno::grafica::potencia(&v).ok_or_else(|| malo("grafica.potencia", &v))?;
        let mut relojes = [None; 2];
        for (reloj, clave) in relojes.iter_mut().zip(["grafica.reloj_graficos", "grafica.reloj_memoria"]) {
            let v = self.leer(clave)?;
            *reloj = entorno::grafica::tramo(&v).ok_or_else(|| malo(clave, &v))?;
        }
        let ajustes = AjustesGrafica { ventilador, potencia, relojes };
        let de_fabrica = ajustes == AjustesGrafica::default();
        if de_fabrica && !self.graficas_fijadas {
            return Ok(());
        }
        let video = self.video.as_ref().ok_or_else(|| String::from("grafica.*: no hay servicio de video"))?;
        let problemas = video.ajustar_graficas(&ajustes).map_err(|e| format!("grafica.*: {} ({:?})", e.texto, e.error))?;
        self.graficas_fijadas = !de_fabrica;
        match problemas.is_empty() {
            true => Ok(()),
            false => Err(format!("grafica.*: {}", problemas.join("; "))),
        }
    }

    fn energia(&mut self) -> Result<(), String> {
        let e = self.energia.as_ref().ok_or_else(|| String::from("energia.*: no hay servicio de política de energía"))?;
        let poner = |c: u32, v: u64, de: &str| {
            e.fijar(c, v).map_err(|x| format!("{}: poner {}: {} ({:?})", de, clave::nombre(c), x.nombre(), x))
        };
        let p = match self.leer("energia.perfil")?.as_str() {
            "ahorro" => perfil::AHORRO,
            "equilibrado" => perfil::EQUILIBRADO,
            "rendimiento" => perfil::RENDIMIENTO,
            otro => return Err(format!("energia.perfil: no hay un perfil «{}»", otro)),
        };
        e.perfil(p).map_err(|x| format!("energia.perfil: {} ({:?})", x.nombre(), x))?;
        let minutos = self.entero("energia.suspender_minutos")?;
        if minutos == 0 {
            poner(clave::ACCION_INACTIVIDAD, accion::NINGUNA, "energia.suspender_minutos")?;
        } else {
            poner(clave::PLAZO_INACTIVIDAD_MS, minutos.saturating_mul(60_000), "energia.suspender_minutos")?;
            poner(clave::ACCION_INACTIVIDAD, accion::SUSPENDER, "energia.suspender_minutos")?;
        }
        let boton = match self.leer("energia.boton_encendido")?.as_str() {
            "apagar" => accion::APAGAR,
            "reiniciar" => accion::REINICIAR,
            "suspender" => accion::SUSPENDER,
            "nada" => accion::NINGUNA,
            "hibernar" => {
                return Err(String::from("energia.boton_encendido = hibernar no se aplica: hibernar escribe en un disco y Nuvarok todavía no lo hace"));
            }
            otro => return Err(format!("energia.boton_encendido: no hay una acción «{}»", otro)),
        };
        poner(clave::ACCION_BOTON_ENCENDIDO, boton, "energia.boton_encendido")
    }

    fn hora(&mut self) -> Result<(), String> {
        let h = self.hora.as_ref().ok_or_else(|| String::from("hora.*: el servicio de hora no corre"))?;
        let texto = self.leer("hora.servidores")?;
        let servidores: Vec<&str> = texto.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        let sincronizar = self.leer("hora.sincronizar")? == "si";
        let mut p = h.politica().map_err(|e| format!("hora: leer la política: {}", e.nombre()))?;
        p.modo = if sincronizar { hora::protocolo::modo::DISCIPLINAR } else { hora::protocolo::modo::OBSERVAR };
        p.predeterminados = servidores.is_empty();
        p.dhcp = servidores.is_empty();
        h.fijar_politica(&p).map_err(|e| format!("hora.sincronizar: {}", e.nombre()))?;
        // Los que se agregaron antes y ya no están dichos se quitan.
        let puestos = h.servidores().map_err(|e| format!("hora: leer los servidores: {}", e.nombre()))?;
        for s in puestos.iter().filter(|s| s.origen == hora::protocolo::origen::USUARIO) {
            if !servidores.contains(&s.nombre.as_str()) {
                h.quitar(&s.nombre, 123).map_err(|e| format!("hora.servidores: quitar {}: {}", s.nombre, e.nombre()))?;
            }
        }
        for s in &servidores {
            if !puestos.iter().any(|p| p.nombre == *s) {
                h.agregar(s, 123, 2).map_err(|e| format!("hora.servidores: agregar {}: {}", s, e.nombre()))?;
            }
        }
        Ok(())
    }

    fn red(&mut self) -> Result<(), String> {
        let r = self.red.as_ref().ok_or_else(|| String::from("red.*: el servicio de red no corre"))?;
        let direccion = self.leer("red.direccion")?;
        let puerta = self.leer("red.puerta")?;
        let dns = self.leer("red.dns")?;
        let reenvio = self.leer("red.reenvio")? == "si";
        let interfaces = r.interfaces().map_err(|e| format!("red: listar las interfaces: {:?}", e))?;
        // El punto de acceso propio tiene la dirección que le pone `red` al compartir.
        let externas: Vec<_> =
            interfaces.iter().filter(|i| i.tipo != red::protocolo::tipo_interfaz::BUCLE && !i.nombre().ends_with("-ap")).collect();
        if direccion == "automatica" {
            // Las direcciones fijas de una red Wi-Fi guardada son de `wifi`, salvo la que
            // se haya puesto desde aquí.
            let puesta = self.fijada.take();
            let de_aqui = |i: &&&red::protocolo::InfoInterfaz| !i.nombre().starts_with("wifi") || puesta == Some(i.id);
            for i in externas.iter().filter(|i| i.configuracion == red::protocolo::configuracion::FIJA).filter(de_aqui) {
                r.quitar_fija(i.id).map_err(|e| format!("red.direccion: quitar la fija de {}: {:?}", i.nombre(), e))?;
                r.dhcp(i.id).map_err(|e| format!("red.direccion: pedir dirección en {}: {:?}", i.nombre(), e))?;
            }
        } else {
            let mal = || format!("red.direccion: «{}» no es automatica ni una dirección como 192.168.1.5/24", direccion);
            let (ip, bits) = direccion.split_once('/').ok_or_else(mal)?;
            let bits: u32 = bits.parse().ok().filter(|b| *b <= 32).ok_or_else(mal)?;
            let mut config = red::ConfigFija {
                direccion: leer_ip(ip).ok_or_else(mal)?,
                mascara: u32::MAX.checked_shl(32 - bits).unwrap_or(0).to_be_bytes(),
                ..Default::default()
            };
            if !puerta.is_empty() {
                config.puerta = leer_ip(&puerta).ok_or_else(|| format!("red.puerta: «{}» no es una dirección", puerta))?;
            }
            for (lugar, texto) in config.dns.iter_mut().zip(dns.split(',').map(str::trim).filter(|t| !t.is_empty())) {
                *lugar = leer_ip(texto).ok_or_else(|| format!("red.dns: «{}» no es una dirección", texto))?;
            }
            let i = externas
                .iter()
                .find(|i| i.enlace != 0)
                .or(externas.first())
                .ok_or_else(|| String::from("red.direccion: no hay ninguna interfaz a la que ponérsela"))?;
            r.fijar(i.id, &config).map_err(|e| format!("red.direccion en {}: {:?}", i.nombre(), e))?;
            self.fijada = Some(i.id);
        }
        let ahora = r.reenvio().map_err(|e| format!("red.reenvio: {:?}", e))?;
        if (ahora.ipv4 != 0) != reenvio || (ahora.ipv6 != 0) != reenvio {
            r.fijar_reenvio(reenvio, reenvio).map_err(|e| format!("red.reenvio: {:?}", e))?;
        }
        if direccion == "automatica" && !(puerta.is_empty() && dns.is_empty()) {
            return Err(String::from("red.puerta y red.dns solo se aplican con una dirección fija en red.direccion"));
        }
        Ok(())
    }

    /// Las claves `wifi.*`. Las que valen `como_quedo` o están vacías no tocan lo que
    /// se haya puesto desde la consola o el escritorio.
    fn wifi(&mut self) -> Result<(), String> {
        let encendido = self.leer("wifi.encendido")?;
        let pais = self.leer("wifi.pais")?;
        let ahorro = self.leer("wifi.ahorro")?;
        let despertar = self.leer("wifi.despertar")?;
        if encendido == "como_quedo" && pais.is_empty() && ahorro == "como_quedo" && despertar == "como_quedo" {
            return Ok(());
        }
        let w = self.wifi.as_ref().ok_or_else(|| String::from("wifi.*: el servicio de Wi-Fi no corre"))?;
        let de = |clave: &str, f: entorno::llamar::Fallo| format!("{}: {}", clave, f.texto);
        if !pais.is_empty() {
            w.pais(&pais).map_err(|f| de("wifi.pais", f))?;
        }
        if ahorro != "como_quedo" {
            let nivel = wifi::mando::AHORROS.iter().position(|a| *a == ahorro).ok_or_else(|| format!("wifi.ahorro: no hay un nivel «{}»", ahorro))?;
            w.ahorro(nivel as u32).map_err(|f| de("wifi.ahorro", f))?;
        }
        if despertar != "como_quedo" {
            w.despertar(u32::from(despertar == "si")).map_err(|f| de("wifi.despertar", f))?;
        }
        if encendido != "como_quedo" {
            let mut tarjetas = w.tarjetas().map_err(|f| de("wifi.encendido", f))?;
            // Al arrancar las tarjetas pueden estar todavía cargando su controlador.
            for _ in 0..20 {
                if tarjetas.iter().any(|t| t.lista) {
                    break;
                }
                nv::hilo::dormir_ns(500_000_000);
                tarjetas = w.tarjetas().map_err(|f| de("wifi.encendido", f))?;
            }
            for t in tarjetas.iter().filter(|t| t.lista && t.encendida != (encendido == "si")) {
                w.encender(t.id, encendido == "si").map_err(|f| de("wifi.encendido", f))?;
            }
        }
        Ok(())
    }

    /// Las claves `modem.*`, como las de `wifi.*`.
    fn modem(&mut self) -> Result<(), String> {
        let encendido = self.leer("modem.encendido")?;
        let itinerancia = self.leer("modem.itinerancia")?;
        let operador = self.leer("modem.operador")?;
        let apn = self.leer("modem.apn")?;
        let mut ordenes = Vec::new();
        if encendido != "como_quedo" {
            ordenes.push(("modem.encendido", format!("radio {}", encendido)));
        }
        if itinerancia != "como_quedo" {
            ordenes.push(("modem.itinerancia", format!("itinerancia {}", itinerancia)));
        }
        if !operador.trim().is_empty() {
            ordenes.push(("modem.operador", format!("operador {}", operador.trim())));
        }
        if !apn.trim().is_empty() {
            ordenes.push(("modem.apn", format!("conectar apn {}", apn.trim())));
        }
        if ordenes.is_empty() {
            return Ok(());
        }
        let m = self.modem.as_ref().ok_or_else(|| String::from("modem.*: los módems no se alcanzan"))?;
        let mut modems = m.estado().map_err(|f| format!("modem.*: {}", f.texto))?;
        // Al arrancar pueden estar todavía cargando.
        for _ in 0..20 {
            if !modems.is_empty() {
                break;
            }
            nv::hilo::dormir_ns(500_000_000);
            modems = m.estado().map_err(|f| format!("modem.*: {}", f.texto))?;
        }
        for x in &modems {
            for (clave, orden) in &ordenes {
                m.orden(&format!("{} {}", x.nombre, orden)).map_err(|f| format!("{}: {}", clave, f.texto))?;
            }
        }
        Ok(())
    }

    /// Las claves `camara.*` y `television.*`: las reglas de permiso que mandan
    /// sobre lo decidido a mano.
    fn camaras(&mut self) -> Result<(), String> {
        let mut reglas = Vec::new();
        for (seccion, clase) in [("camara", camara::permisos::Clase::Camara), ("television", camara::permisos::Clase::Television)] {
            let por_defecto = self.leer(&format!("{}.permiso", seccion))?;
            if let Some(d) = camara::permisos::Decision::de_palabra(&por_defecto) {
                reglas.push((String::new(), clase, d));
            }
            for (lista, decision) in [
                ("permitidos", camara::permisos::Decision::Permitir),
                ("negados", camara::permisos::Decision::Negar),
                ("preguntar", camara::permisos::Decision::Preguntar),
            ] {
                let nombres = self.leer(&format!("{}.{}", seccion, lista))?;
                for n in nombres.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    reglas.push((String::from(n), clase, decision));
                }
            }
        }
        // Sin nada que decir y sin haber dicho nada, el servicio ni se toca.
        if reglas.is_empty() && self.camara_propia.is_none() {
            return Ok(());
        }
        if self.camara_propia.is_none() {
            let primera = self.camara.as_ref().ok_or_else(|| String::from("camara.*: no hay servicio de cámaras"))?;
            let canal = primera.encargar_conexion("").map_err(|f| format!("camara: otra conexión: {}", f.texto))?;
            self.camara_propia = Some(camara::Cliente::nuevo(canal));
        }
        let c = self.camara_propia.as_ref().ok_or_else(|| String::from("camara.*: no hay conexión"))?;
        c.configurar_permisos(&reglas).map_err(|f| format!("camara: poner los permisos: {}", f.texto))
    }

    fn sonido(&mut self) -> Result<(), String> {
        let s = self.sonido.as_ref().ok_or_else(|| String::from("sonido.*: el servicio de sonido no corre"))?;
        let volumen = self.entero("sonido.volumen")?.min(100) as u32;
        let silencio = self.leer("sonido.silencio")? == "si";
        let listar = || s.salidas().map_err(|e| format!("sonido: listar las salidas: {}", e.texto));
        let mut salidas = listar()?;
        if !salidas.iter().any(|s| s.utilizable != 0) {
            // Las tarjetas pueden estar todavía cargando: `REVISAR` contesta
            // cuando terminan.
            s.revisar().map_err(|e| format!("sonido: revisar: {}", e.texto))?;
            salidas = listar()?;
        }
        let mut fallos = String::new();
        for salida in salidas.iter().filter(|s| s.utilizable != 0) {
            if let Err(e) = s.volumen(salida.id, volumen) {
                fallos.push_str(&format!("sonido.volumen en «{}»: {}. ", salida.nombre(), e.texto));
            }
            if let Err(e) = s.silencio(salida.id, silencio) {
                fallos.push_str(&format!("sonido.silencio en «{}»: {}. ", salida.nombre(), e.texto));
            }
        }
        if fallos.is_empty() { Ok(()) } else { Err(fallos) }
    }

    fn bluetooth(&mut self) -> Result<(), String> {
        let b = self.bluetooth.as_ref().ok_or_else(|| String::from("bluetooth.*: el servicio de Bluetooth no corre"))?;
        let mut nombre = self.leer("bluetooth.nombre")?;
        if nombre.is_empty() {
            nombre = self.leer("sistema.nombre")?;
        }
        let fallo = |f: bluetooth::cliente::Fallo| format!("bluetooth: {}", f.texto);
        b.nombrar(&nombre).map_err(fallo)?;
        b.visible(self.leer("bluetooth.visible")? == "si").map_err(fallo)?;
        b.encender(self.leer("bluetooth.encendido")? == "si").map_err(fallo)
    }

    fn memoria(&mut self) -> Result<(), String> {
        if self.leer("memoria.respaldo")? != "si" {
            return self.quitar_respaldo();
        }
        let r = self
            .respaldo
            .as_mut()
            .ok_or_else(|| String::from("memoria.respaldo: no se puede, el paquete de arranque no trae el programa o falta el recurso raíz"))?;
        if r.corriendo.is_some() {
            return Ok(());
        }
        let (nuestro, suyo) = base::par()?;
        let mut entregas = vec![base::entrega(suyo, respaldo::NOMBRE_CANAL)];
        for (tipo, nombre) in [
            (TipoRecurso::RespaldoMemoria, respaldo::RECURSO_RESPALDO),
            (TipoRecurso::Mediciones, respaldo::RECURSO_MEDICIONES),
            (TipoRecurso::Energia, nv::energia::NOMBRE_ENTREGA),
        ] {
            let d = r.raiz.derivar(tipo).map_err(|e| format!("memoria.respaldo: derivar {:?}: {}", tipo, e.nombre()))?;
            entregas.push(Entrega { manija: d.en_manija(), papel: papel::RECURSO, indice: tipo as u32, nombre: String::from(nombre) });
        }
        let archivo = Archivo::entero(respaldo::NOMBRE_ARCHIVO, &r.programa).map_err(|e| format!("memoria.respaldo: {}", e.nombre()))?;
        let l = nv::lanzar::lanzar(&r.grupo, "respaldo", &archivo, &[], entregas).map_err(|f| format!("memoria.respaldo: {}", f))?;
        let cliente = respaldo::Cliente::nuevo(nuestro);
        // Comprimido en memoria: no toca ningún disco.
        match cliente.agregar_comprimida(0, 0) {
            Ok(id) => {
                r.corriendo = Some((cliente, id, l.proceso));
                Ok(())
            }
            Err(e) => {
                let _ = l.proceso.terminar(0);
                Err(format!("memoria.respaldo: {}", e))
            }
        }
    }

    /// Devuelve a la memoria lo comprimido y termina el servicio. Si no se
    /// puede devolver, sigue corriendo: terminarlo perdería páginas.
    fn quitar_respaldo(&mut self) -> Result<(), String> {
        let Some(r) = &mut self.respaldo else { return Ok(()) };
        let Some((cliente, id, proceso)) = r.corriendo.take() else { return Ok(()) };
        match cliente.quitar(id) {
            Ok(_) => {
                let _ = proceso.terminar(0);
                Ok(())
            }
            Err(e) => {
                r.corriendo = Some((cliente, id, proceso));
                Err(format!("memoria.respaldo: no se pudo quitar y sigue puesto: {}", e))
            }
        }
    }

    fn medicion(&mut self) -> Result<(), String> {
        let mut activa = self.leer("medicion.activa")? == "si";
        let limite = self.entero("medicion.limite_mb")? << 20;
        let Some(m) = &mut self.medicion else {
            return if activa { Err(String::from("medicion.activa: inicio no dio con quién medir")) } else { Ok(()) };
        };
        if !m.preguntada {
            let imagen = m.pedir(Escritor::default().u32(grabador::PEDIDA), &[])?;
            m.preguntada = true;
            if !imagen.is_empty() && m.archivos.leer_todo(PEDIDA_POR).ok().as_deref() != Some(imagen.as_bytes()) {
                if !activa {
                    self.configuracion.fijar("medicion.activa", "si", None).map_err(|f| format!("medicion.activa: {}", f))?;
                    activa = true;
                }
                // Si la carpeta ya está, falla; si no se puede crear, lo dice lo que sigue.
                let _ = m.archivos.crear_directorio(CARPETA, 0o700);
                m.archivos.escribir_archivo(PEDIDA_POR, imagen.as_bytes(), 0o600).map_err(|e| format!("escribir {}: {}", PEDIDA_POR, e))?;
            }
        }
        let adjuntas: Vec<Adjunto<'_>> = m.disco.iter().map(|c| Adjunto::igual(c)).collect();
        let dicho = m.pedir(Escritor::default().u32(grabador::AJUSTAR).u32(u32::from(activa)).u64(limite), &adjuntas)?;
        // Ya la tiene.
        m.disco = None;
        // Sin disco no habría dónde guardar lo que quede.
        if activa && m.instalada && dicho.is_empty() {
            m.perro.cuidar(&m.equipo)?;
        } else {
            m.perro.soltar(&m.equipo);
        }
        let recordado = m.recordar(activa);
        if !dicho.is_empty() {
            return Err(format!("medicion.*: {}", dicho));
        }
        recordado
    }

    fn cuentas(&mut self) -> Result<(), String> {
        let u = self.usuarios.as_ref().ok_or_else(|| String::from("cuentas.*: no hay sesión del dueño en usuarios"))?;
        let antes = u.politica().map_err(|e| format!("cuentas: leer la política: {}", e))?;
        let numero = |c| -> Result<u32, String> { Ok(self.entero(c)?.try_into().unwrap_or(u32::MAX)) };
        let mut p = antes;
        p.intentos = numero("cuentas.intentos")?;
        p.espera_inicial_ms = self.entero("cuentas.espera_segundos")?.saturating_mul(1000);
        p.espera_maxima_ms = p.espera_maxima_ms.max(p.espera_inicial_ms);
        p.largo_minimo = numero("cuentas.largo_minimo")?;
        if p != antes {
            u.configurar_politica(&p).map_err(|e| format!("cuentas.*: {}", e))?;
        }
        Ok(())
    }
}

fn leer_ip(texto: &str) -> Option<[u8; 4]> {
    let mut ip = [0u8; 4];
    let mut partes = texto.split('.');
    for b in &mut ip {
        *b = partes.next()?.parse().ok()?;
    }
    partes.next().is_none().then_some(ip)
}
