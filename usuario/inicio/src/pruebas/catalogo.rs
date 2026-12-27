//! El catálogo de controladores: lanza el servicio `catalogo` del paquete de
//! arranque con `ARRANQUE.PAQ`, le da los discos donde está
//! `CONTROLADORES.PAQ` conforme arrancan y comprueba que entrega el módulo de
//! cada aparato de la máquina.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::catalogo::{ARCHIVO, Cliente, Fuente, NOMBRE_CANAL};
use controlador::{HUELLA, Identidad, indice, texto_huella};
use nv::entrada::ProgramaInicial;
use nv::interfaz::papel;
use nv::lanzar::{Archivo, Entrega, lanzar};
use nv::tiempo::Instante;
use nv::{Canal, Error, Inicio, Memoria};

use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};
use crate::pruebas::administrador::Prueba as Administrador;
use crate::pruebas::disco::Servicio as Disco;
use crate::pruebas::usb::Prueba as Usb;

/// El servicio corriendo y la conexión de `inicio`, la que dice dónde buscar.
pub struct Prueba {
    cliente: Arc<Cliente>,
    particion: Option<[u8; 16]>,
}

fn falla(que: &str, f: controlador::Fallo) -> Falla {
    Falla::texto(format!("{}: {}", que, f))
}

impl Prueba {
    pub fn cliente(&self) -> Arc<Cliente> {
        Arc::clone(&self.cliente)
    }

    /// Ya hay discos: ahí puede estar `CONTROLADORES.PAQ`.
    pub fn con_disco(&self, disco: Option<&Disco>) -> Result<(), Falla> {
        let Some(d) = disco else { return Ok(()) };
        // De solo lectura: el catálogo nunca escribe.
        let canal = d.lectura.conectar_canal(true).en("disco: CONECTAR")?;
        self.cliente.abrir(Fuente::Disco, &canal, self.particion).map_err(|f| falla("catálogo: ABRIR en los discos", f))
    }

    /// Ya hay USB, la última fuente.
    pub fn con_usb(&self, usb: Option<&Usb>) -> Result<(), Falla> {
        if let Some(u) = usb {
            let canal = u.cliente().conectar_canal().en("usb: CONECTAR")?;
            self.cliente.abrir(Fuente::Usb, &canal, self.particion).map_err(|f| falla("catálogo: ABRIR en el USB", f))?;
        }
        self.cliente.fin().map_err(|f| falla("catálogo: FIN", f))
    }
}

/// Lanza el servicio sin probarlo.
pub fn encender(ctx: &Ctx, inicio: &Inicio) -> Result<Prueba, Falla> {
    lanzar_servicio(ctx, inicio).map(|(p, _)| p)
}

fn lanzar_servicio(ctx: &Ctx, inicio: &Inicio) -> Result<(Prueba, String), Falla> {
    let programas = inicio.programas_con_indice();
    let hallar = |nombre: &str| programas.iter().find(|p: &&ProgramaInicial| p.nombre.eq_ignore_ascii_case(nombre));
    let programa = hallar(ARCHIVO)
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", ARCHIVO), Error::NoEncontrado))?;
    let (nuestro, suyo) = Canal::crear().en("CanalCrear")?;
    let mut entregas = vec![Entrega { manija: suyo.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(NOMBRE_CANAL) }];
    // Sin él sigue: el servicio lo dice y espera al otro paquete.
    if let Some(p) = hallar(indice::ARRANQUE) {
        let manija = p.memoria.manija().duplicar_igual().en("ManijaDuplicar")?;
        entregas.push(Entrega { manija, papel: papel::PROGRAMA, indice: p.indice, nombre: p.nombre.clone() });
    }
    let archivo = Archivo::entero(ARCHIVO, &programa.memoria).en("MemoriaTamano")?;
    let t0 = Instante::ahora();
    let lanzado = lanzar(ctx.grupo()?, NOMBRE_CANAL, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let medido = format!("proceso {} en {}", lanzado.proceso.id().en("ObjetoLeerPropiedad(ID)")?, t0.transcurrido());
    Ok((Prueba { cliente: Arc::new(Cliente::nuevo(nuestro)), particion: inicio.particion_de_arranque() }, medido))
}

/// Lanza el servicio y comprueba lo que contesta antes de que haya discos.
pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio, administrador: Option<&Administrador>) -> Option<Prueba> {
    informe.seccion("catálogo de controladores");
    let mut prueba = None;
    informe.probar("Lanzar catalogo con ARRANQUE.PAQ", || {
        let (p, medido) = lanzar_servicio(ctx, inicio)?;
        prueba = Some(p);
        Ok(dice("cargó catalogo.elf con su canal y el paquete de arranque de controladores", medido))
    });
    let p = prueba?;
    informe.probar_con("Qué módulo le toca a cada aparato de la máquina (CONSULTAR)", |detalle| consultar(&p, administrador, detalle));
    informe.probar("Módulo y firmware que no existen (MODULO, FIRMWARE)", || rechazos(&p));
    Some(p)
}

fn consultar(p: &Prueba, administrador: Option<&Administrador>, detalle: &mut Vec<String>) -> R {
    let (_, estado) = p.cliente.estado().map_err(|f| falla("catálogo: ESTADO", f))?;
    detalle.extend(estado.lines().map(String::from));
    detalle.push(format!("huella de esta construcción: {}", texto_huella(&HUELLA)));
    let admin = administrador.ok_or_else(|| Falla::con_error("el administrador de aparatos no está corriendo", Error::EstadoIncorrecto))?;
    let (lista, _) = admin.listar_actual()?;
    let mut con_modulo = 0;
    for e in &lista {
        let id: Identidad = admin.identidad(e)?;
        let candidatos = p.cliente.candidatos(&id).map_err(|f| falla("catálogo: CONSULTAR", f))?;
        if let Some(c) = candidatos.first() {
            con_modulo += 1;
            detalle.push(format!("{} ({}): «{}» de la familia {}, y {} más", e.nombre(), id.describir(), c.modulo, c.familia, candidatos.len() - 1));
        }
    }
    Ok(dice("preguntó por todos los aparatos del administrador", format!("{} aparatos, {} con módulo en el catálogo", lista.len(), con_modulo)))
}

fn rechazos(p: &Prueba) -> R {
    let modulo = p.cliente.modulo("ctl-prueba-que-no-existe", false);
    exigir(matches!(&modulo, Err(f) if f.error() == Error::NoEncontrado), || format!("un módulo que no existe dio {:?}", modulo.as_ref().map(|_| "un módulo").map_err(|f| format!("{}", f))))?;
    let firmware = p.cliente.firmware("prueba/no-existe.bin", false);
    exigir(firmware.is_err(), || String::from("un firmware que no existe se entregó"))?;
    let texto = firmware.err().map(|f| format!("{}", f)).unwrap_or_default();
    Ok(dice("pidió un módulo y un firmware que no están", texto))
}

/// Con los discos ya dados: `CONTROLADORES.PAQ` se encuentra, y de él sale el
/// módulo de cada aparato.
pub fn con_los_discos(informe: &mut Informe, p: &Prueba, administrador: Option<&Administrador>) {
    informe.seccion("catálogo de controladores: lo que está en el disco");
    informe.probar_con("Módulos de los aparatos de la máquina leídos de los paquetes (MODULO)", |detalle| modulos(p, administrador, detalle));
}

fn modulos(p: &Prueba, administrador: Option<&Administrador>, detalle: &mut Vec<String>) -> R {
    let admin = administrador.ok_or_else(|| Falla::con_error("el administrador de aparatos no está corriendo", Error::EstadoIncorrecto))?;
    let (lista, _) = admin.listar_actual()?;
    let mut hechos: Vec<String> = Vec::new();
    for e in &lista {
        for c in p.cliente.candidatos(&admin.identidad(e)?).map_err(|f| falla("catálogo: CONSULTAR", f))? {
            if hechos.contains(&c.modulo) {
                continue;
            }
            let t0 = Instante::ahora();
            let memoria: Memoria = p.cliente.modulo(&c.modulo, true).map_err(|f| falla(&format!("catálogo: MODULO «{}»", c.modulo), f))?;
            let mut magia = [0u8; 4];
            memoria.leer(0, &mut magia).en("MemoriaLeer del módulo")?;
            exigir(magia == *b"\x7fELF", || format!("«{}» no empieza como un ELF: {:02x?}", c.modulo, magia))?;
            exigir(memoria.escribir(0, &magia).is_err(), || format!("la memoria de «{}» se puede escribir", c.modulo))?;
            detalle.push(format!("{}: {} KiB en {}", c.modulo, memoria.tamano().en("MemoriaTamano")? / 1024, t0.transcurrido()));
            hechos.push(c.modulo);
        }
    }
    let (_, estado) = p.cliente.estado().map_err(|f| falla("catálogo: ESTADO", f))?;
    detalle.extend(estado.lines().map(String::from));
    Ok(dice("pidió el módulo de cada aparato que tiene uno", format!("{} módulos, de solo lectura", hechos.len())))
}
