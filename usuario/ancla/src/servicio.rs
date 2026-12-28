//! El servicio: quién pide, qué protege cada orden y cómo se atiende.

mod huella;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::{Credencial, ErrorArchivos, TipoNodo};
use entorno::ancla::{Estado, orden, proteccion};
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Atender, Contestacion, Servidor, canal_adjunto};
use entorno::sistema::PUNTO_DISCO;
use nv::canal::ManijaRecibida;
use nv::interfaz::{Instante as Plazo, Paquete, TipoObjeto, TipoRecurso, proteccion_base, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Proceso, Recurso, eprintln};

use crate::ajustes::{self, Ajustes};
use crate::discos::Discos;
use crate::llave::{self, de_archivos};
use crate::opticas;
use crate::registro::Registro;
use crate::sesiones::{SISTEMA, Sesion, Sesiones};

/// El grupo de quienes administran la máquina: el que `sistema` le da a la
/// persona al instalar y el que puede cambiar la configuración.
const ADMINISTRADORES: &str = "configuracion";

const CLAVE_USB: u64 = 1;
const PRIMERA_CLAVE_CONFIGURACION: u64 = 16;

/// Lo que recibe el servicio al arrancar.
pub struct Entregas {
    /// La primera conexión, la de `sistema`.
    pub canal: Canal,
    /// Con `archivos`, del dueño de la máquina.
    pub archivos: Canal,
    /// Con `usuarios`, ya dentro de la sesión del dueño.
    pub usuarios: Canal,
    pub raiz: Recurso,
    pub usb: Option<Canal>,
    /// Conexión con `disco` que puede escribir.
    pub disco: Option<Canal>,
    /// Conexión con `capas` que puede escribir.
    pub capas: Option<Canal>,
    /// El disco desde el que arrancó Nuvarok.
    pub arranque: Option<archivos::discos::Origen>,
}

struct Ancla {
    archivos: Archivos,
    usuarios: usuarios::Cliente,
    raiz: Recurso,
    sesiones: Sesiones,
    /// Las conexiones con el sudo normal abierto y las claves de las de
    /// `archivos` que se le dieron a cada una.
    con_sudo: BTreeMap<u64, Vec<u64>>,
    discos: Discos,
    ajustes: Ajustes,
    /// El hilo que lee la configuración: su clave en el puerto y su canal.
    configuracion: Option<(u64, Canal)>,
    siguiente_clave: u64,
    registro: Registro,
    primera: Option<u64>,
    /// La llave guardada ya leída (`ESTADO` se pide seguido).
    llave_vista: Option<llave::Marca>,
    /// El dedo que se está comprobando para levantar.
    huella: Option<huella::Pedida>,
}

/// Qué protege cada una y qué se puede romper con ella.
fn descripcion(p: u32) -> (&'static str, &'static str) {
    match p {
        proteccion::DISCOS => (
            "los discos en crudo (particiones, formatos y montajes de volúmenes)",
            "borrar o dañar los archivos y sistemas que haya en el disco",
        ),
        proteccion::SISTEMA => (
            "lo del sistema (/sistema y lo de otras personas)",
            "dejar el sistema sin arrancar o sin cuentas, o perder archivos ajenos",
        ),
        proteccion::ARRANQUE => (
            "lo que hace arrancar la máquina (la partición de arranque y las variables de UEFI)",
            "dejar la máquina sin arrancar",
        ),
        proteccion::APARATOS => (
            "los aparatos en crudo (recursos del núcleo)",
            "colgar la máquina, dañar datos o dejar un aparato sin responder",
        ),
        proteccion::CUENTAS => ("las cuentas de otras personas", "dejar fuera a alguien o actuar en su nombre"),
        proteccion::GESTORES => (
            "tener más de un gestor de paquetes",
            "tener dos gestores que instalen lo mismo y no saber de cuál salió cada programa",
        ),
        _ => ("las protecciones de la base del núcleo", "dejar que un programa pise el núcleo y la máquina se caiga"),
    }
}

fn texto_negado(que: &str, faltan: u32) -> String {
    let mut t = format!("sin derechos para {}.", que);
    for (bit, nombre) in proteccion::NOMBRES {
        if faltan & bit != 0 {
            let (protege, rompe) = descripcion(bit);
            t.push_str(&format!(" La protección «{}» guarda {}; sin ella se puede {}: con el super sudo se hace: super-sudo {}", nombre, protege, rompe, nombre));
        }
    }
    t
}

fn nombres(p: u32) -> String {
    let v: Vec<&str> = proteccion::NOMBRES.iter().filter(|n| p & n.0 != 0).map(|n| n.1).collect();
    v.join(", ")
}

fn tipo_recurso(n: u32) -> R<TipoRecurso> {
    use TipoRecurso as T;
    const TIPOS: [T; 21] = [
        T::Raiz,
        T::Aparatos,
        T::PuertosEs,
        T::MemoriaFisica,
        T::Energia,
        T::Acpi,
        T::Reloj,
        T::Registro,
        T::Mediciones,
        T::Interrupciones,
        T::Virtualizacion,
        T::Pantalla,
        T::VariablesEfi,
        T::Seguridad,
        T::ErroresHardware,
        T::Hibernacion,
        T::Estadisticas,
        T::Depuracion,
        T::RespaldoMemoria,
        T::Ancla,
        T::Anfitrion,
    ];
    TIPOS
        .iter()
        .copied()
        .find(|t| *t as u32 == n)
        .ok_or_else(|| Fallo::nuevo(Error::ArgumentoInvalido, format!("no hay ningún tipo de recurso {}", n)))
}

/// La ruta sin barras de más; `.` y `..` no se admiten.
fn normalizar(punto: &str) -> R<String> {
    let partes: Vec<&str> = punto.split('/').filter(|p| !p.is_empty()).collect();
    if !punto.starts_with('/') || partes.iter().any(|p| *p == "." || *p == "..") {
        return Err(Fallo::nuevo(
            Error::ArgumentoInvalido,
            format!("«{}» no sirve de punto de montaje: tiene que ser una ruta desde «/», sin «.» ni «..»", punto),
        ));
    }
    Ok(format!("/{}", partes.join("/")))
}

impl Ancla {
    fn abiertas(&mut self, sesion: u64) -> u32 {
        let puestas = self.ajustes.puestas;
        let s = self.sesiones.sesion(sesion);
        let levantadas = if s.vence.vencido() { 0 } else { s.levantadas };
        proteccion::TODAS & !puestas | levantadas
    }

    fn persona(&mut self, conexion: u64) -> String {
        let s = self.sesiones.de(conexion);
        self.sesiones.sesion(s).persona.clone()
    }

    /// El fallo, anotado en el registro.
    fn negar(&mut self, conexion: u64, f: Fallo) -> Fallo {
        let p = self.persona(conexion);
        self.registro.negado(&p, &f.texto);
        f
    }

    /// Como `negar`, para órdenes que también fallan por otras causas: solo
    /// anota lo que es una negativa.
    fn si_negada(&mut self, conexion: u64, f: Fallo) -> Fallo {
        if matches!(f.error, Error::SinDerechos | Error::Ocupado) { self.negar(conexion, f) } else { f }
    }

    fn anotar(&mut self, conexion: u64, que: &str) {
        let p = self.persona(conexion);
        self.registro.hecho(&p, que);
    }

    fn exigir(&mut self, conexion: u64, p: u32, que: &str) -> R<()> {
        let s = self.sesiones.de(conexion);
        let faltan = p & !self.abiertas(s);
        if faltan == 0 {
            return Ok(());
        }
        let f = Fallo::nuevo(Error::SinDerechos, texto_negado(que, faltan));
        Err(self.negar(conexion, f))
    }

    fn revocar(&self, claves: Vec<u64>, persona: &str) {
        for clave in claves {
            match self.archivos.revocar_clave(clave) {
                Ok(_) => {}
                // Ya la habían cerrado.
                Err(e) if e.es(ErrorArchivos::NoExiste) => {}
                Err(e) => eprintln!("ancla: no se pudo revocar una conexión con archivos de «{}»: {}", persona, e),
            }
        }
    }

    /// Retira lo entregado con protecciones que la sesión ya no tiene abiertas.
    fn retirar_dado(&mut self, s: &mut SesionDada, abiertas: u32) {
        if abiertas & proteccion::SISTEMA == 0 {
            self.revocar(core::mem::take(&mut s.dado.archivos), &s.persona);
        }
        if abiertas & proteccion::CUENTAS == 0 {
            for (u, _archivos) in core::mem::take(&mut s.dado.usuarios) {
                match u.salir() {
                    Ok(()) => {}
                    Err(e) if e.es(usuarios::ErrorUsuarios::SinSesion) => {}
                    Err(e) => eprintln!("ancla: no se pudo cerrar una sesión del dueño dada a «{}»: {}", s.persona, e),
                }
            }
        }
        // Al soltar el canal, quien vigila retira lo que dio.
        s.dado.vigias.retain(|(p, _)| abiertas & p == *p);
        s.dado.unidades.retain(|(p, _)| abiertas & p == *p);
        if abiertas & proteccion::BASE == 0 {
            for (_, p) in core::mem::take(&mut s.dado.procesos) {
                // `EstadoIncorrecto`: el proceso ya terminó.
                if let Err(e) = self.raiz.ancla_levantar(Some(&p), 0)
                    && e != Error::EstadoIncorrecto
                {
                    eprintln!("ancla: no se pudieron volver a poner las protecciones de la base: {} ({:?})", e.nombre(), e);
                }
            }
        }
    }

    fn ajustar(&mut self, sesion: u64) {
        let abiertas = self.abiertas(sesion);
        let dado = core::mem::take(&mut self.sesiones.sesion(sesion).dado);
        let persona = self.sesiones.sesion(sesion).persona.clone();
        // Se saca del registro para usar a la vez el ancla y lo entregado.
        let mut resto = SesionDada { persona, dado };
        self.retirar_dado(&mut resto, abiertas);
        self.sesiones.sesion(sesion).dado = resto.dado;
    }

    fn ajustar_todas(&mut self) {
        for s in self.sesiones.ids() {
            self.ajustar(s);
        }
    }

    /// Una sesión que se olvida: no le queda nada abierto.
    fn olvidar(&mut self, s: Option<Sesion>) {
        if let Some(s) = s {
            let mut resto = SesionDada { persona: s.persona, dado: s.dado };
            self.retirar_dado(&mut resto, 0);
        }
    }

    /// Comprueba la llave del dueño, con la espera por claves malas de la sesión.
    fn comprobar_llave(&mut self, conexion: u64, clave: &[u8]) -> R<()> {
        let guardada = llave::guardada(&self.archivos)?.ok_or_else(|| {
            Fallo::nuevo(
                Error::EstadoIncorrecto,
                "todavía no hay super sudo: se define al instalar, o desde la sesión del dueño con «super-sudo definir»",
            )
        });
        let guardada = guardada.map_err(|f| self.negar(conexion, f))?;
        let sesion = self.sesiones.de(conexion);
        if let Some(falta) = self.sesiones.sesion(sesion).espera_restante() {
            let f = Fallo::nuevo(
                Error::Ocupado,
                format!("demasiadas claves malas en esta sesión: no se acepta otra hasta dentro de {} s", falta.como_ms().div_ceil(1000)),
            );
            return Err(self.negar(conexion, f));
        }
        let Ajustes { intentos, espera_s, .. } = self.ajustes;
        if llave::comprobar(clave, &guardada)? {
            self.sesiones.sesion(sesion).clave_buena();
            return Ok(());
        }
        let s = self.sesiones.sesion(sesion);
        s.clave_mala(intentos, espera_s);
        let espera = s.espera_restante().map_or_else(String::new, |d| format!("; espere {} s antes de otra", d.como_ms().div_ceil(1000)));
        let f = Fallo::nuevo(Error::SinDerechos, format!("la clave del super sudo no es esa{}", espera));
        Err(self.negar(conexion, f))
    }

    fn levantar(&mut self, conexion: u64, l: &mut Lector<'_>, unidad_s: u64) -> R<Contestacion> {
        let (p, cuanto, clave) = (l.u32()?, l.u32()?, l.trozo()?);
        if p == 0 || p & !proteccion::TODAS != 0 {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("no hay protecciones {:#x} que levantar", p)));
        }
        self.comprobar_llave(conexion, clave)?;
        let id = self.sesiones.de(conexion);
        let segundos = u64::from(cuanto) * unidad_s;
        let s = self.sesiones.sesion(id);
        s.levantadas |= p;
        s.vence = if segundos == 0 { Instante::INFINITO } else { Instante::ahora().mas(Duracion::desde_s(segundos)) };
        let hasta = if segundos == 0 { String::from("hasta bajarlo o cerrar la sesión") } else { format!("por {} s", segundos) };
        self.anotar(conexion, &format!("levantó {} {}", nombres(p), hasta));
        Ok(Contestacion::default())
    }

    /// El sudo normal: la contraseña de la persona, que comprueba `usuarios` con
    /// su propia espera por contraseñas malas (D-058).
    fn sudo(&mut self, conexion: u64, clave: &[u8]) -> R<Contestacion> {
        let id = self.sesiones.de(conexion);
        let sesion = self.sesiones.sesion(id);
        if sesion.credencial.is_none() {
            let f = Fallo::nuevo(Error::SinDerechos, "esta conexión no habla por ninguna persona: no hay contraseña que comprobar");
            return Err(self.negar(conexion, f));
        }
        let (persona, dueno) = (sesion.persona.clone(), sesion.dueno);
        if dueno {
            // La cuenta del dueño no tiene otra contraseña que su llave.
            self.comprobar_llave(conexion, clave)?;
        } else {
            let de_usuarios = |que: &str, e: usuarios::ErrorServicio| Fallo::nuevo(Error::SinDerechos, format!("{}: {}", que, e));
            let administra = self
                .usuarios
                .info_grupo(ADMINISTRADORES)
                .and_then(|g| Ok(self.usuarios.info_usuario(&persona)?.grupos.contains(&g.gid)))
                .map_err(|e| de_usuarios("no se pudo saber si administra la máquina", e))?;
            if !administra {
                let f = Fallo::nuevo(
                    Error::SinDerechos,
                    format!(
                        "«{}» no está en el grupo «{}», el de quienes administran esta máquina; el dueño la mete con «super-sudo grupos meter {} {}»",
                        persona, ADMINISTRADORES, ADMINISTRADORES, persona
                    ),
                );
                return Err(self.negar(conexion, f));
            }
            let entrada = self
                .usuarios
                .abrir_conexion()
                .map_err(|e| de_usuarios("otra conexión con usuarios", e))?
                .con_origen("sudo");
            if let Err(e) = entrada.entrar(&persona, clave) {
                let f = de_usuarios("la contraseña no se aceptó", e);
                return Err(self.negar(conexion, f));
            }
            // Solo era para comprobarla.
            if let Err(e) = entrada.salir() {
                eprintln!("ancla: no se pudo cerrar la sesión con que se comprobó la contraseña de «{}»: {}", persona, e);
            }
        }
        self.con_sudo.entry(conexion).or_default();
        self.anotar(conexion, "abrió el sudo");
        Ok(Contestacion::default())
    }

    /// La conexión de root de una distribución.
    fn distribucion(&mut self, conexion: u64, id: &str) -> R<Contestacion> {
        if !self.con_sudo.contains_key(&conexion) {
            let f = Fallo::nuevo(Error::SinDerechos, format!("sin derechos para ser root en «{}»: se corre con «sudo»", id));
            return Err(self.negar(conexion, f));
        }
        if id.is_empty() || id.starts_with('.') || id.contains('/') {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("«{}» no es una distribución", id)));
        }
        let sesion = self.sesiones.de(conexion);
        let Some(fuera) = self.sesiones.sesion(sesion).credencial else {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, "la sesión quedó sin su credencial"));
        };
        let raiz = format!("{}/{}", entorno::linux::RUTA, id);
        // Un enlace llevaría la zona a otro lugar.
        let tipo = self.archivos.atributos_sin_seguir(&raiz).map_err(|e| de_archivos(e, "mirar la distribución"))?.tipo;
        if tipo != TipoNodo::Directorio {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("{} no es un directorio", raiz)));
        }
        let c = self
            .archivos
            .crear_limitada(&Credencial::dueno_de_la_maquina(0, 0), &fuera, &raiz)
            .map_err(|e| de_archivos(e, "crear la conexión de root de la distribución"))?;
        self.con_sudo.entry(conexion).or_default().push(c.clave());
        self.anotar(conexion, &format!("fue root en «{}»", id));
        Ok(c.en_canal().into())
    }

    fn definir(&mut self, conexion: u64, clave: &[u8]) -> R<Contestacion> {
        let sesion = self.sesiones.de(conexion);
        if sesion != SISTEMA && !self.sesiones.sesion(sesion).dueno {
            let f = Fallo::nuevo(Error::SinDerechos, "el super sudo es la llave del dueño: solo se define desde su sesión");
            return Err(self.negar(conexion, f));
        }
        if llave::guardada(&self.archivos)?.is_some() {
            let f = Fallo::nuevo(Error::YaExiste, "ya hay super sudo: se cambia con «super-sudo cambiar», sabiendo el actual");
            return Err(self.negar(conexion, f));
        }
        llave::guardar(&self.archivos, clave)?;
        self.huella_olvidar_todas();
        self.anotar(conexion, "definió el super sudo");
        Ok(Contestacion::default())
    }

    fn identificar(&mut self, conexion: u64, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        if self.sesiones.de(conexion) != SISTEMA {
            let f = Fallo::nuevo(Error::SinDerechos, "esta conexión ya habla por una persona: no se vuelve a identificar");
            return Err(self.negar(conexion, f));
        }
        let testigo = canal_adjunto(manijas)?;
        let i = self
            .usuarios
            .verificar(&testigo, None)
            .map_err(|e| Fallo::nuevo(Error::SinDerechos, format!("usuarios no reconoce el testigo: {}", e)))?;
        let vieja = self.sesiones.identificar(conexion, &i.nombre, i.dueno, (i.sesion, i.uid));
        let mut credencial = Credencial::nueva(i.uid, i.gid);
        for g in &i.grupos {
            if !credencial.agregar_grupo(*g) {
                break;
            }
        }
        let sesion = self.sesiones.de(conexion);
        self.sesiones.sesion(sesion).credencial = Some(credencial);
        self.olvidar(vieja);
        Ok(Contestacion::default())
    }

    fn recurso(&mut self, conexion: u64, n: u32) -> R<Contestacion> {
        let tipo = tipo_recurso(n)?;
        let pide = match tipo {
            TipoRecurso::Raiz => {
                let f = Fallo::nuevo(Error::SinDerechos, "el recurso raíz no se entrega nunca: solo lo tiene el ancla");
                return Err(self.negar(conexion, f));
            }
            TipoRecurso::VariablesEfi => proteccion::ARRANQUE,
            TipoRecurso::Ancla => proteccion::BASE,
            _ => proteccion::APARATOS,
        };
        self.exigir(conexion, pide, &format!("pedir el recurso {:?}", tipo))?;
        let r = self
            .raiz
            .derivar(tipo)
            .map_err(|e| Fallo::nuevo(e, format!("derivar el recurso {:?}: {} ({:?})", tipo, e.nombre(), e)))?;
        self.anotar(conexion, &format!("tomó el recurso {:?}", tipo));
        Ok(Contestacion { cuerpo: Escritor::default(), manijas: alloc::vec![r.en_manija()] })
    }

    fn levantar_base(&mut self, conexion: u64, mascara: u32, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        if mascara & !proteccion_base::TODAS != 0 {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("no hay protecciones de la base {:#x}", mascara)));
        }
        let proceso = match manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Proceso) => Proceso::desde_manija(m.manija),
            _ => return Err(Fallo::nuevo(Error::ArgumentoInvalido, "la petición no trae el proceso")),
        };
        let id = proceso.info().map_err(Fallo::from)?.id;
        let sesion = self.sesiones.de(conexion);
        let suyo = self.sesiones.sesion(sesion).dado.procesos.iter().any(|p| p.0 == id);
        // Volver a poner lo que la misma sesión levantó no necesita nada.
        if mascara != 0 || !suyo {
            self.exigir(conexion, proteccion::BASE, "cambiar las protecciones de la base de un proceso")?;
        }
        self.raiz.ancla_levantar(Some(&proceso), mascara).map_err(|e| {
            Fallo::nuevo(e, format!("el núcleo no levantó las protecciones de la base {:#x}: {} ({:?})", mascara, e.nombre(), e))
        })?;
        let lista = &mut self.sesiones.sesion(sesion).dado.procesos;
        lista.retain(|p| p.0 != id);
        if mascara != 0 {
            lista.push((id, proceso));
        }
        self.anotar(conexion, &format!("protecciones de la base {:#x} para el proceso {}", mascara, id));
        Ok(Contestacion::default())
    }

    fn archivos_del_dueno(&mut self, conexion: u64) -> R<Contestacion> {
        self.exigir(conexion, proteccion::SISTEMA, "tener la conexión del dueño con archivos")?;
        let c = self
            .archivos
            .crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0)
            .map_err(|e| de_archivos(e, "crear la conexión del dueño"))?;
        let sesion = self.sesiones.de(conexion);
        self.sesiones.sesion(sesion).dado.archivos.push(c.clave());
        self.anotar(conexion, "tomó la conexión del dueño con archivos");
        Ok(c.en_canal().into())
    }

    fn usuarios_del_dueno(&mut self, conexion: u64) -> R<Contestacion> {
        self.exigir(conexion, proteccion::CUENTAS, "tener la conexión del dueño con usuarios")?;
        let de_usuarios = |e: usuarios::ErrorServicio| Fallo::nuevo(Error::EstadoIncorrecto, format!("usuarios no dio la sesión del dueño: {}", e));
        let dueno = self.usuarios.yo().map_err(de_usuarios)?.nombre;
        let otra = self.usuarios.cambiar_de_usuario(&dueno, None).map_err(de_usuarios)?;
        let copia = otra.usuarios.canal().duplicar_igual().map_err(Fallo::from)?;
        let mia = usuarios::Cliente::nuevo(Canal::desde_manija(copia)).con_plazo(Duracion::desde_s(10));
        let sesion = self.sesiones.de(conexion);
        self.sesiones.sesion(sesion).dado.usuarios.push((mia, otra.archivos));
        self.anotar(conexion, "tomó la conexión del dueño con usuarios");
        Ok(otra.usuarios.en_canal().into())
    }

    /// Si un montaje en `punto` escribe lo del sistema, además de los discos.
    fn exigir_punto(&mut self, conexion: u64, punto: &str, que: &str) -> R<()> {
        if self.sesiones.de(conexion) == SISTEMA {
            return Ok(());
        }
        self.exigir(conexion, proteccion::DISCOS, que)?;
        let del_sistema = punto == "/"
            // En `/disco` está la instalación, que `sistema` pudo montar antes.
            || ["/sistema", "/personas", entorno::linux::RUTA, PUNTO_DISCO].iter().any(|d| punto.strip_prefix(d).is_some_and(|r| r.is_empty() || r.starts_with('/')))
            || self.discos.punto_del_sistema(punto);
        if del_sistema {
            self.exigir(conexion, proteccion::SISTEMA, que)?;
        }
        // Un enlace simbólico en el camino llevaría a otro lugar que el comprobado.
        let mut camino = String::new();
        for parte in punto.split('/').filter(|p| !p.is_empty()) {
            camino.push('/');
            camino.push_str(parte);
            if let Ok(a) = self.archivos.atributos_sin_seguir(&camino)
                && a.tipo == TipoNodo::EnlaceSimbolico
            {
                let f = Fallo::nuevo(Error::ArgumentoInvalido, format!("«{}» es un enlace simbólico: dé la ruta a la que lleva", camino));
                return Err(self.negar(conexion, f));
            }
        }
        Ok(())
    }

    fn atender(&mut self, s: &mut Servidor, conexion: u64, operacion: u32, l: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let mut e = Escritor::default();
        match operacion {
            orden::IDENTIFICAR => return self.identificar(conexion, manijas),
            orden::ESTADO => {
                let definido = llave::definida(&self.archivos, &mut self.llave_vista)?;
                let base = self.raiz.ancla_info(None).map_or(0, |i| i.1);
                let id = self.sesiones.de(conexion);
                let puestas = self.ajustes.puestas;
                let sesion = self.sesiones.sesion(id);
                let levantadas = if sesion.vence.vencido() { 0 } else { sesion.levantadas };
                let vence_ns = if levantadas == 0 || sesion.vence == Instante::INFINITO { 0 } else { sesion.vence.como_ns() as u64 };
                let (persona, dueno) = (sesion.persona.clone(), sesion.dueno);
                let sudo = self.con_sudo.contains_key(&conexion);
                Estado { definido, puestas, levantadas, vence_ns, base, persona, dueno, sudo }.escribir(&mut e);
            }
            orden::DEFINIR => return self.definir(conexion, l.trozo()?),
            orden::CAMBIAR => {
                let (vieja, nueva) = (l.trozo()?, l.trozo()?);
                llave::validar(nueva)?;
                self.comprobar_llave(conexion, vieja)?;
                llave::guardar(&self.archivos, nueva)?;
                // Lo que se permitió con la llave vieja no vale con la nueva.
                self.huella_olvidar_todas();
                self.anotar(conexion, "cambió el super sudo");
            }
            orden::LEVANTAR => return self.levantar(conexion, l, 60),
            orden::LEVANTAR_SEGUNDOS => return self.levantar(conexion, l, 1),
            orden::HUELLA_SUPER_SUDO => return self.huella_marcar(conexion, l),
            orden::HUELLA_LEVANTAR => return self.huella_levantar(conexion, l),
            orden::HUELLA_ESTADO => return self.huella_estado(conexion),
            orden::HUELLA_CANCELAR => self.huella_cancelar(conexion),
            orden::SUDO => return self.sudo(conexion, l.trozo()?),
            orden::DISTRIBUCION => return self.distribucion(conexion, &l.texto()?),
            orden::BAJAR => {
                let id = self.sesiones.de(conexion);
                let sesion = self.sesiones.sesion(id);
                sesion.levantadas = 0;
                sesion.vence = Instante::INFINITO;
                self.ajustar(id);
                self.anotar(conexion, "bajó el super sudo");
            }
            orden::VERIFICAR => {
                let p = l.u32()?;
                let otra = if manijas.is_empty() {
                    conexion
                } else {
                    let extremo = canal_adjunto(manijas)?.info().map_err(Fallo::from)?.id_relacionado;
                    self.sesiones.por_extremo(extremo).ok_or_else(|| {
                        Fallo::nuevo(Error::NoEncontrado, "el canal adjunto no es una conexión con el ancla: no se sabe de quién es")
                    })?
                };
                let id = self.sesiones.de(otra);
                e.u32(p & self.abiertas(id));
            }
            orden::RECURSO => return self.recurso(conexion, l.u32()?),
            orden::LEVANTAR_BASE => return self.levantar_base(conexion, l.u32()?, manijas),
            orden::ARCHIVOS => return self.archivos_del_dueno(conexion),
            orden::USUARIOS => return self.usuarios_del_dueno(conexion),
            orden::DISCOS => {
                let discos = self.discos.lista()?;
                e.u32(discos.len() as u32);
                for d in &discos {
                    d.escribir(&mut e);
                }
            }
            orden::LEER => {
                let (disco, primero, n) = (l.u32()?, l.u64()?, l.u32()?);
                let id = self.sesiones.de(conexion);
                if id != SISTEMA && !self.sesiones.sesion(id).dueno {
                    self.exigir(conexion, proteccion::DISCOS, "leer un disco en crudo")?;
                }
                e.trozo(&self.discos.leer(disco, primero, n)?);
            }
            orden::ESCRIBIR => {
                let (disco, primero, datos) = (l.u32()?, l.u64()?, l.trozo()?);
                self.exigir(conexion, proteccion::DISCOS, "escribir en un disco en crudo")?;
                let pedido = self.discos.preparar_escritura(disco, primero, datos.len()).map_err(|f| self.si_negada(conexion, f))?;
                if pedido.toca_arranque {
                    self.exigir(conexion, proteccion::ARRANQUE, "escribir en lo que arranca la máquina")?;
                }
                self.discos.escribir(conexion, &pedido, datos, &self.archivos).map_err(|f| self.si_negada(conexion, f))?;
            }
            orden::VACIAR => self.discos.vaciar(conexion, l.u32()?)?,
            orden::MONTAR => {
                let (disco, primero, bloques, solo_lectura) = (l.u32()?, l.u64()?, l.u64()?, l.u32()? != 0);
                let (punto, formato) = (normalizar(&l.texto()?)?, l.texto()?);
                self.exigir_punto(conexion, &punto, "montar un volumen")?;
                let de_sistema = self.sesiones.de(conexion) == SISTEMA;
                if !de_sistema && !solo_lectura && self.discos.toca_el_arranque(disco, primero, bloques)? {
                    self.exigir(conexion, proteccion::ARRANQUE, "montar con escritura una partición de arranque")?;
                }
                let dicho = self
                    .discos
                    .montar(&self.archivos, disco, primero, bloques, solo_lectura, &punto, &formato, de_sistema)
                    .map_err(|f| self.si_negada(conexion, f))?;
                self.anotar(conexion, &format!("montó un tramo del disco {} en «{}»", disco, punto));
                e.texto(&dicho);
            }
            orden::DESMONTAR => {
                let punto = normalizar(&l.texto()?)?;
                self.exigir_punto(conexion, &punto, "desmontar un volumen")?;
                self.discos.desmontar(&self.archivos, &punto)?;
                self.anotar(conexion, &format!("desmontó «{}»", punto));
            }
            orden::UNIDADES => {
                let unidades = opticas::unidades(self.discos.internos(), &self.archivos)?;
                e.u32(unidades.len() as u32);
                for u in &unidades {
                    u.escribir(&mut e);
                }
            }
            orden::UNIDAD => {
                let (id, entera, desmontar) = (l.u32()?, l.u32()? != 0, l.u32()? != 0);
                if entera {
                    self.exigir(conexion, proteccion::DISCOS, "mandarle cualquier orden a una unidad")?;
                }
                let (canal, vida) = opticas::entregar(self.discos.internos(), &self.archivos, id, entera, desmontar)?;
                let sesion = self.sesiones.de(conexion);
                let dadas = &mut self.sesiones.sesion(sesion).dado.unidades;
                dadas.retain(|v| v.1.leer().err() != Some(Error::ParCerrado));
                dadas.push((if entera { proteccion::DISCOS } else { 0 }, vida));
                if entera {
                    self.anotar(conexion, &format!("tomó la unidad {}", id));
                }
                return Ok(canal.into());
            }
            orden::RAID => {
                let (grupos, fallos) = self.discos.raid()?;
                e.u32(grupos.len() as u32);
                for g in &grupos {
                    g.escribir(&mut e);
                }
                e.textos(&fallos);
            }
            orden::RAID_ARMAR => {
                let (disco, volumen, opciones) = (l.u32()?, l.texto()?, l.u32()?);
                self.exigir(conexion, proteccion::DISCOS, "armar un RAID")?;
                let hechos = self.discos.raid_armar(&self.archivos, disco, &volumen, opciones).map_err(|f| self.si_negada(conexion, f))?;
                self.anotar(conexion, &format!("armó el RAID del disco {}: {}", disco, hechos.join(", ")));
                e.textos(&hechos);
            }
            orden::RAID_SOLTAR => {
                let nodo = l.u32()?;
                self.exigir(conexion, proteccion::DISCOS, "soltar un RAID")?;
                self.discos.raid_soltar(&self.archivos, nodo).map_err(|f| self.si_negada(conexion, f))?;
                self.anotar(conexion, &format!("soltó el volumen de RAID {}", nodo));
            }
            orden::RAID_AGREGAR => {
                let (nodo, disco) = (l.u32()?, l.u32()?);
                self.exigir(conexion, proteccion::DISCOS, "darle un disco a un RAID")?;
                // Se borra entero: también lo que arranque desde él.
                if self.discos.toca_el_arranque(disco, 0, u64::MAX)? {
                    self.exigir(conexion, proteccion::ARRANQUE, "darle a un RAID un disco que arranca la máquina")?;
                }
                self.discos.raid_agregar(&self.archivos, nodo, disco).map_err(|f| self.si_negada(conexion, f))?;
                self.anotar(conexion, &format!("sumó el disco {} al volumen de RAID {}", disco, nodo));
            }
            orden::RAID_SACAR => {
                let (nodo, miembro) = (l.u32()?, l.u32()?);
                self.exigir(conexion, proteccion::DISCOS, "sacar un disco de un RAID")?;
                self.discos.raid_sacar(nodo, miembro)?;
                self.anotar(conexion, &format!("sacó el miembro {} del volumen de RAID {}", miembro, nodo));
            }
            orden::RAID_COMPROBAR => {
                let (nodo, reparar) = (l.u32()?, l.u32()? != 0);
                self.exigir(conexion, proteccion::DISCOS, "comprobar un RAID")?;
                self.discos.raid_comprobar(nodo, reparar)?;
            }
            orden::VIGIA => {
                let p = l.u32()?;
                if p == 0 || p & !proteccion::TODAS != 0 {
                    return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("no hay protecciones {:#x} que vigilar", p)));
                }
                self.exigir(conexion, p, "esto")?;
                let (suyo, mio) = Canal::crear().map_err(Fallo::from)?;
                let sesion = self.sesiones.de(conexion);
                let vigias = &mut self.sesiones.sesion(sesion).dado.vigias;
                vigias.retain(|v| v.1.leer().err() != Some(Error::ParCerrado));
                vigias.push((p, mio));
                return Ok(suyo.into());
            }
            orden::CAPAS => {
                if self.primera != Some(conexion) {
                    let f = Fallo::nuevo(Error::SinDerechos, "la conexión con capas solo se le da al ancla por la primera conexión");
                    return Err(self.negar(conexion, f));
                }
                let nueva = if manijas.is_empty() { None } else { Some(capas::Cliente::nuevo(canal_adjunto(manijas)?)) };
                let perdido = self.discos.cambiar_capas(nueva, &self.archivos);
                self.anotar(conexion, &format!("cambió de capas: {}", if perdido.is_empty() { String::from("no había nada armado") } else { perdido.join("; ") }));
                e.textos(&perdido);
            }
            orden::CONFIGURACION => {
                if self.primera != Some(conexion) {
                    let f = Fallo::nuevo(Error::SinDerechos, "la configuración del ancla solo se le da por la primera conexión");
                    return Err(self.negar(conexion, f));
                }
                let lectura = ajustes::lanzar(canal_adjunto(manijas)?).map_err(Fallo::from)?;
                let clave = self.siguiente_clave;
                self.siguiente_clave += 1;
                s.observar(&lectura, clave, senales::LEGIBLE | senales::PAR_CERRADO).map_err(Fallo::from)?;
                if let Some((vieja, _)) = self.configuracion.replace((clave, lectura)) {
                    let _ = s.puerto.cancelar_espera(vieja);
                }
            }
            orden::REGISTRO => {
                let id = self.sesiones.de(conexion);
                let sesion = self.sesiones.sesion(id);
                // El sistema y el dueño ven todo; los demás, lo suyo.
                let de = (id != SISTEMA && !sesion.dueno).then(|| sesion.persona.clone());
                e.textos(&self.registro.lineas(de.as_deref()));
            }
            _ => return Err(Fallo::nuevo(Error::NoSoportado, format!("el ancla no tiene la orden {}", operacion))),
        }
        Ok(e.into())
    }
}

/// Lo entregado a una sesión, separado del registro para poder retirarlo.
struct SesionDada {
    persona: String,
    dado: crate::sesiones::Dado,
}

impl Atender for Ancla {
    fn peticion(&mut self, s: &mut Servidor, conexion: u64, operacion: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        // Lo que venció se retira antes de atender nada más.
        self.vencer();
        self.atender(s, conexion, operacion, cuerpo, manijas)
    }

    fn abierta(&mut self, s: &mut Servidor, conexion: u64, de: Option<u64>) {
        let extremo = s.canal(conexion).and_then(|c| c.info().ok()).map_or(0, |i| i.id);
        if de.is_none() {
            self.primera = Some(conexion);
        }
        self.sesiones.abrir(conexion, extremo, de);
    }

    fn cerrada(&mut self, _s: &mut Servidor, conexion: u64) {
        self.discos.cerrada(conexion);
        self.huella_cancelar(conexion);
        if let Some(claves) = self.con_sudo.remove(&conexion) {
            let persona = self.persona(conexion);
            self.revocar(claves, &persona);
        }
        let s = self.sesiones.cerrar(conexion);
        self.olvidar(s);
    }

    fn paquete(&mut self, s: &mut Servidor, p: &Paquete) {
        if p.clave == CLAVE_USB {
            if !self.discos.atender_avisos() {
                let _ = s.puerto.cancelar_espera(CLAVE_USB);
                self.discos.avisos = None;
            }
            return;
        }
        let Some((clave, canal)) = &self.configuracion else { return };
        if p.clave != *clave {
            return;
        }
        let clave = *clave;
        loop {
            match canal.leer() {
                Ok(m) => match Ajustes::de_mensaje(&m.datos) {
                    Ok(a) => self.ajustes = a,
                    Err(e) => eprintln!("ancla: la lectura de la configuración no se entiende: {} ({:?})", e.nombre(), e),
                },
                Err(Error::DebeEsperar) => break,
                Err(_) => {
                    // Sin configuración, todo puesto.
                    self.ajustes = Ajustes::default();
                    let _ = s.puerto.cancelar_espera(clave);
                    self.configuracion = None;
                    break;
                }
            }
        }
        self.ajustar_todas();
    }

    fn plazo(&self) -> Plazo {
        self.sesiones.proximo_vencimiento().plazo()
    }

    fn vuelta(&mut self, _s: &mut Servidor) {
        self.vencer();
    }
}

impl Ancla {
    fn vencer(&mut self) {
        for id in self.sesiones.vencidas() {
            let s = self.sesiones.sesion(id);
            let (persona, p) = (s.persona.clone(), s.levantadas);
            s.levantadas = 0;
            s.vence = Instante::INFINITO;
            self.ajustar(id);
            self.registro.hecho(&persona, &format!("venció lo levantado: {}", nombres(p)));
        }
    }
}

/// Atiende hasta que se cierre la primera conexión.
pub fn servir(e: Entregas) -> i64 {
    let mut servidor = match Servidor::nuevo("ancla") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("ancla: no se pudo crear el puerto: {} ({:?})", e.nombre(), e);
            return -(e as i64);
        }
    };
    let discos = Discos::nuevos(e.usb.map(usb::Cliente::nuevo), e.disco.map(disco::Cliente::nuevo), e.capas.map(capas::Cliente::nuevo), e.arranque);
    if let Some(a) = &discos.avisos
        && let Err(e) = servidor.observar(a.canal(), CLAVE_USB, senales::LEGIBLE | senales::PAR_CERRADO)
    {
        eprintln!("ancla: no se pueden observar los avisos de usb: {} ({:?})", e.nombre(), e);
    }
    let mut ancla = Ancla {
        archivos: Archivos::nuevo(e.archivos),
        usuarios: usuarios::Cliente::nuevo(e.usuarios),
        raiz: e.raiz,
        sesiones: Sesiones::nuevas(),
        con_sudo: BTreeMap::new(),
        discos,
        ajustes: Ajustes::default(),
        configuracion: None,
        siguiente_clave: PRIMERA_CLAVE_CONFIGURACION,
        registro: Registro::default(),
        primera: None,
        llave_vista: None,
        huella: None,
    };
    opticas::vigilar(ancla.discos.internos(), &ancla.archivos);
    let codigo = servidor.atender(e.canal, &mut ancla);
    // Nada de lo entregado sobrevive al ancla.
    for claves in core::mem::take(&mut ancla.con_sudo).into_values() {
        ancla.revocar(claves, "al terminar");
    }
    for id in ancla.sesiones.ids() {
        let dado = core::mem::take(&mut ancla.sesiones.sesion(id).dado);
        ancla.retirar_dado(&mut SesionDada { persona: String::from("al terminar"), dado }, 0);
    }
    codigo
}
