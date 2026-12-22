//! Las protecciones de la base que levanta el ancla (declaración
//! `nucleo-ancla`), una por una sobre este mismo proceso: sin levantar se
//! niega, levantada se puede, y al bajarla se vuelve a negar. La de la
//! configuración de aparatos se prueba en `aparatos`, que ya abre uno.
//! También las secuencias de la consola: sobre una pantalla en memoria, donde
//! se mira cada celda y cada píxel, y en la de verdad.
//!
//! De la RAM ajena solo se lee, el puerto 0x61 solo se lee, y el único MSR que
//! se escribe recibe el mismo valor que tenía.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::asm;
use core::fmt::Write;

use biblioteca as nv;
use comun::arranque::{FormatoPixel, Pantalla};
use comun::texto::{Celda, Color, Consola, Lienzo};
use nv::interfaz::{
    ArgumentosProceso, Cache, EventoSeguridad, TipoRecurso, evento_seguridad, mapeo, proteccion_base,
};
use nv::{Error, Memoria, Proceso, Recurso};

use crate::apoyo::Mapeo;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

const RWX: u32 = mapeo::LEER | mapeo::ESCRIBIR | mapeo::EJECUTAR;
const PUERTO: u16 = 0x61;
const MSR_APIC_BASE: u32 = 0x1B;
/// SYSENTER_CS: Nuvarok entra al núcleo con `syscall` y no lo usa.
const MSR_SYSENTER_CS: u32 = 0x174;
/// Primero del rango que los fabricantes dejan para hipervisores: en la
/// máquina real no existe.
const MSR_INEXISTENTE: u32 = 0x4000_0000;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("ancla: protecciones de la base");
    informe.probar("AnclaInfo y AnclaLevantar: recurso, máscara, herencia y evento", || llamadas(ctx));
    informe.probar("W_X: código propio en una página escribible y ejecutable", || w_x(ctx));
    informe.probar("MEMORIA: leer RAM que administra el núcleo", || memoria(ctx));
    informe.probar("PUERTOS: leer el puerto 0x61 del núcleo", || puerto(ctx));
    informe.probar("REGISTROS: MSR en cada CPU y uno que no existe", || registros(ctx));
    informe.probar("Consola: secuencias sobre una pantalla en memoria", consola_en_memoria);
    informe.probar("Consola: tamaño y secuencias en la pantalla", consola_real);
    informe.probar("Consola: el registro del núcleo sin secuencias", || registro(ctx));
}

/// Protecciones levantadas para este proceso; al soltarla se bajan todas.
pub struct Levantada<'a>(&'a Recurso);

impl<'a> Levantada<'a> {
    pub fn nueva(recurso: &'a Recurso, mascara: u32) -> Result<Levantada<'a>, Falla> {
        recurso.ancla_levantar(None, mascara).en("AnclaLevantar")?;
        Ok(Levantada(recurso))
    }

    pub fn bajar(self) -> Result<(), Falla> {
        self.0.ancla_levantar(None, 0).en("AnclaLevantar(0)")?;
        let (quedan, _) = self.0.ancla_info(None).en("AnclaInfo")?;
        exigir(quedan == 0, || format!("tras bajarlas todas quedan levantadas {:#x}", quedan))
    }
}

impl Drop for Levantada<'_> {
    fn drop(&mut self) {
        let _ = self.0.ancla_levantar(None, 0);
    }
}

/// Exige que `r` sea justo el error `esperado`.
fn negado<T>(r: Result<T, Error>, esperado: Error, que: &str) -> Result<(), Falla> {
    match r {
        Err(e) if e == esperado => Ok(()),
        Err(e) => Err(Falla::con_error(format!("{}: se esperaba {} y dio", que, esperado.nombre()), e)),
        Ok(_) => Err(Falla::texto(format!("{}: se aceptó y debía dar {}", que, esperado.nombre()))),
    }
}

fn llamadas(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    let r = raiz.derivar(TipoRecurso::Ancla).en("RecursoDerivar(Ancla)")?;
    let (levantadas, conocidas) = r.ancla_info(None).en("AnclaInfo")?;
    exigir(levantadas == 0 && conocidas == proteccion_base::TODAS, || {
        format!("levantadas {:#x} y conocidas {:#x}", levantadas, conocidas)
    })?;
    let otro = raiz.derivar(TipoRecurso::Registro).en("RecursoDerivar(Registro)")?;
    negado(otro.ancla_info(None), Error::SinDerechos, "AnclaInfo con un recurso de registro")?;
    negado(otro.ancla_levantar(None, 1), Error::SinDerechos, "AnclaLevantar con un recurso de registro")?;
    negado(
        r.ancla_levantar(None, proteccion_base::TODAS + 1),
        Error::ArgumentoInvalido,
        "AnclaLevantar con una protección desconocida",
    )?;

    let seguridad = raiz.derivar(TipoRecurso::Seguridad).en("RecursoDerivar(Seguridad)")?;
    let desde = seguridad.seguridad_info().en("SeguridadInfo")?.proximo_evento;
    let levantada = Levantada::nueva(&r, proteccion_base::W_X)?;
    let yo = Proceso::actual().en("ProcesoActual")?;
    let (mia, _) = r.ancla_info(Some(&yo)).en("AnclaInfo(este proceso)")?;
    exigir(mia == proteccion_base::W_X, || format!("tras levantar W_X la máscara es {:#x}", mia))?;
    // Un hijo de quien tiene una levantada nace sin ninguna, y levantarle otra
    // no cambia la de este. Nunca arranca: se va con sus manijas.
    let nombre = "ancla-hijo";
    let argumentos =
        ArgumentosProceso { nombre: nombre.as_ptr() as u64, largo_nombre: nombre.len() as u64, ..Default::default() };
    let (hijo, _espacio) = Proceso::crear(ctx.grupo()?, &argumentos).en("ProcesoCrear")?;
    let (heredada, _) = r.ancla_info(Some(&hijo)).en("AnclaInfo(hijo)")?;
    exigir(heredada == 0, || format!("el hijo nació con {:#x} levantadas", heredada))?;
    r.ancla_levantar(Some(&hijo), proteccion_base::PUERTOS).en("AnclaLevantar(hijo)")?;
    let (del_hijo, _) = r.ancla_info(Some(&hijo)).en("AnclaInfo(hijo)")?;
    let (mia, _) = r.ancla_info(None).en("AnclaInfo")?;
    exigir(del_hijo == proteccion_base::PUERTOS && mia == proteccion_base::W_X, || {
        format!("el hijo quedó con {:#x} y este proceso con {:#x}", del_hijo, mia)
    })?;
    levantada.bajar()?;

    let mut eventos = vec![EventoSeguridad::default(); 256];
    let (n, _) = seguridad.seguridad_leer(desde, &mut eventos).en("SeguridadLeer")?;
    let vistos: Vec<(u64, u64)> = eventos[..n]
        .iter()
        .filter(|e| e.tipo == evento_seguridad::ANCLA)
        .map(|e| (e.datos[0], e.datos[1]))
        .collect();
    let (w_x, puertos) = (u64::from(proteccion_base::W_X), u64::from(proteccion_base::PUERTOS));
    exigir(vistos == [(w_x, 0), (puertos, 0), (0, w_x)], || format!("los eventos ANCLA fueron {:x?}", vistos))?;
    Ok(dice(
        "levantó W_X para sí y PUERTOS para un hijo sin arrancar, y bajó la suya",
        "otro recurso da SinDerechos, el hijo nació sin ninguna, cada máscara es de su proceso y quedaron los tres eventos ANCLA",
    ))
}

/// Pide mapear RWX y pasar a RWX un mapeo RW: las dos se deben negar.
fn w_x_negado(objeto: &Memoria, cuando: &str) -> Result<(), Falla> {
    negado(Mapeo::de(objeto, 4096, RWX).map_err(|f| f.error().unwrap_or(Error::Interno)), Error::ArgumentoInvalido, cuando)?;
    let rw = Mapeo::de(objeto, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
    // SEGURIDAD: el mapeo es propio y no hay referencias a él.
    let r = unsafe { nv::memoria::proteger(rw.direccion(), 4096, RWX) };
    negado(r, Error::ArgumentoInvalido, cuando)
}

/// Escribe en `mapa` una función que devuelve `valor`, y la llama.
fn escribir_y_correr(mapa: &Mapeo, valor: u32) -> Result<(), Falla> {
    // mov eax, valor; ret
    let mut codigo = [0xB8, 0, 0, 0, 0, 0xC3];
    codigo[1..5].copy_from_slice(&valor.to_le_bytes());
    for (i, byte) in codigo.iter().enumerate() {
        mapa.escribir_u8(i, *byte)?;
    }
    // SEGURIDAD: la página es propia, ejecutable, y tiene una función completa
    // con la convención de C que solo cambia `eax`.
    let funcion: extern "C" fn() -> u32 = unsafe { core::mem::transmute(mapa.direccion()) };
    let dio = funcion();
    exigir(dio == valor, || format!("el código escrito debía devolver {:#x} y devolvió {:#x}", valor, dio))
}

fn w_x(ctx: &Ctx) -> R {
    let objeto = Memoria::crear(4096).en("MemoriaCrear")?;
    w_x_negado(&objeto, "RWX sin levantar W_X")?;
    let levantada = Levantada::nueva(ctx.raiz()?, proteccion_base::W_X)?;
    {
        let mapa = Mapeo::de(&objeto, 4096, RWX)?;
        escribir_y_correr(&mapa, 0x1111)?;
        // La página ya es ejecutable: se cambia y se vuelve a correr.
        escribir_y_correr(&mapa, 0x2222)?;
    }
    {
        let mapa = Mapeo::de(&objeto, 4096, mapeo::LEER | mapeo::ESCRIBIR)?;
        // SEGURIDAD: el mapeo es propio y no hay referencias a él.
        unsafe { nv::memoria::proteger(mapa.direccion(), 4096, RWX) }.en("EspacioProteger(RWX)")?;
        escribir_y_correr(&mapa, 0x3333)?;
    }
    levantada.bajar()?;
    w_x_negado(&objeto, "RWX tras bajar W_X")?;
    Ok(dice(
        "mapeó y protegió una página RWX, escribió en ella tres funciones y las llamó",
        "antes y después de levantarla los dos caminos dan ArgumentoInvalido",
    ))
}

fn memoria(ctx: &Ctx) -> R {
    const PAGINAS: usize = 16;
    const LARGO: usize = PAGINAS * 4096;
    let raiz = ctx.raiz()?;
    // La primera de estas direcciones que el núcleo niega por ser RAM suya.
    let base = [16u64, 64, 256, 512, 1024, 1536]
        .into_iter()
        .map(|mib| mib << 20)
        .find(|&f| matches!(Memoria::fisica(raiz, f, LARGO as u64), Err(Error::ArgumentoInvalido)))
        .ok_or_else(|| Falla::texto("ninguna de las direcciones probadas es RAM administrada por el núcleo"))?;
    let levantada = Levantada::nueva(raiz, proteccion_base::MEMORIA)?;
    let objeto = Memoria::fisica(raiz, base, LARGO as u64).en("MemoriaFisica(RAM administrada)")?;
    for cache in [Cache::SinCache, Cache::CombinarEscrituras, Cache::EscrituraDirecta] {
        negado(objeto.cache(cache), Error::ArgumentoInvalido, "MemoriaCache distinta de la normal sobre RAM")?;
    }
    // Se lee por el mapeo y por el núcleo. Alguna página puede cambiar entre
    // las dos lecturas (es de otro): basta con que coincidan casi todas.
    let mapa = Mapeo::de(&objeto, LARGO, mapeo::LEER)?;
    let mut por_nucleo = vec![0u8; 4096];
    let mut iguales = 0;
    for p in 0..PAGINAS {
        objeto.leer((p * 4096) as u64, &mut por_nucleo).en("MemoriaLeer")?;
        let mut igual = true;
        for (i, byte) in por_nucleo.iter().enumerate() {
            igual &= mapa.leer_u8(p * 4096 + i)? == *byte;
        }
        iguales += usize::from(igual);
    }
    exigir(iguales >= PAGINAS / 2, || format!("solo {} de {} páginas se leyeron igual por los dos caminos", iguales, PAGINAS))?;
    drop(mapa);
    drop(objeto);
    levantada.bajar()?;
    negado(Memoria::fisica(raiz, base, LARGO as u64), Error::ArgumentoInvalido, "MemoriaFisica tras bajar MEMORIA")?;
    Ok(dice(
        format!("leyó {} KiB de RAM del núcleo en {:#x}, sin escribirla", LARGO / 1024, base),
        format!("{} de {} páginas iguales por el mapeo y por MemoriaLeer; otra caché se niega; sin levantar, ArgumentoInvalido", iguales, PAGINAS),
    ))
}

fn puerto(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    negado(raiz.puertos_es(PUERTO, 1, true), Error::SinDerechos, "PuertosEs sin levantar PUERTOS")?;
    let levantada = Levantada::nueva(raiz, proteccion_base::PUERTOS)?;
    raiz.puertos_es(PUERTO, 1, true).en("PuertosEs(0x61)")?;
    let leido: u8;
    // SEGURIDAD: el puerto está habilitado para este proceso y leerlo no tiene
    // efecto (estado de la puerta del PIT y del altavoz).
    unsafe { asm!("in al, dx", in("dx") PUERTO, out("al") leido, options(nomem, nostack, preserves_flags)) };
    raiz.puertos_es(PUERTO, 1, false).en("PuertosEs(0x61, quitar)")?;
    levantada.bajar()?;
    negado(raiz.puertos_es(PUERTO, 1, true), Error::SinDerechos, "PuertosEs tras bajar PUERTOS")?;
    Ok(dice(
        "habilitó el puerto 0x61, lo leyó con `in` y lo soltó",
        format!("lectura {:#04x}; antes y después de levantarla, SinDerechos", leido),
    ))
}

fn registros(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    negado(raiz.msr_leer(0, MSR_APIC_BASE), Error::SinDerechos, "MsrLeer sin levantar REGISTROS")?;
    let levantada = Levantada::nueva(raiz, proteccion_base::REGISTROS)?;
    let mut bases = Vec::new();
    let mut de_arranque = 0;
    for cpu in 0..ctx.cpus {
        let valor = raiz.msr_leer(cpu, MSR_APIC_BASE).en(&format!("MsrLeer(cpu {}, IA32_APIC_BASE)", cpu))?;
        // Bit 11: APIC encendido; bit 8: CPU de arranque.
        exigir(valor & (1 << 11) != 0, || format!("la CPU {} dice {:#x}: el APIC apagado", cpu, valor))?;
        de_arranque += u32::from(valor & (1 << 8) != 0);
        bases.push(valor & !0xfff);
        negado(raiz.msr_leer(cpu, MSR_INEXISTENTE), Error::Hardware, "MsrLeer de un MSR que no existe")?;
    }
    exigir(de_arranque == 1 && bases.iter().all(|b| *b == bases[0]), || {
        format!("{} CPU se dicen la de arranque; bases {:x?}", de_arranque, bases)
    })?;
    negado(raiz.msr_leer(u32::MAX, MSR_APIC_BASE), Error::FueraDeRango, "MsrLeer en una CPU que no existe")?;
    let antes = raiz.msr_leer(0, MSR_SYSENTER_CS).en("MsrLeer(SYSENTER_CS)")?;
    raiz.msr_escribir(0, MSR_SYSENTER_CS, antes).en("MsrEscribir(SYSENTER_CS, el mismo valor)")?;
    let despues = raiz.msr_leer(0, MSR_SYSENTER_CS).en("MsrLeer(SYSENTER_CS)")?;
    exigir(antes == despues, || format!("SYSENTER_CS era {:#x} y quedó en {:#x}", antes, despues))?;
    levantada.bajar()?;
    negado(raiz.msr_leer(0, MSR_APIC_BASE), Error::SinDerechos, "MsrLeer tras bajar REGISTROS")?;
    negado(raiz.msr_escribir(0, MSR_SYSENTER_CS, antes), Error::SinDerechos, "MsrEscribir tras bajar REGISTROS")?;
    Ok(dice(
        format!("leyó IA32_APIC_BASE y un MSR inexistente en las {} CPU", ctx.cpus),
        format!("base {:#x} en todas y una sola de arranque; el inexistente da Hardware y el núcleo sigue", bases[0]),
    ))
}

// --- Consola ---------------------------------------------------------------------------------

const COLUMNAS: usize = 20;
/// Filas de la región; la pantalla tiene una más arriba y otra abajo.
const FILAS: usize = 4;
const PIXELES_FILA: usize = COLUMNAS * 8 * 16;
const AJENO: u32 = 0xA5A5_A5A5;

/// Lo que dejó una serie de escrituras.
#[derive(PartialEq)]
struct Vista {
    celdas: Vec<Celda>,
    posicion: (usize, usize),
    pixeles: Vec<u32>,
}

impl Vista {
    fn de<'t>(escrituras: impl Iterator<Item = &'t str>) -> Result<Vista, Falla> {
        let mut pixeles = vec![AJENO; PIXELES_FILA * (FILAS + 2)];
        let mut celdas = vec![Celda::vacia(Color::TEXTO, Color::FONDO); COLUMNAS * FILAS];
        let pantalla = Pantalla {
            fisica: 0,
            tamano: (pixeles.len() * 4) as u64,
            ancho: (COLUMNAS * 8) as u32,
            alto: ((FILAS + 2) * 16) as u32,
            pixeles_por_linea: (COLUMNAS * 8) as u32,
            formato: FormatoPixel::AzulVerdeRojo,
            mascaras: [0; 4],
        };
        // SEGURIDAD: `pixeles` tiene justo `tamano` bytes y nadie más lo toca
        // hasta que la consola deja de usarse.
        let lienzo = unsafe { Lienzo::nuevo(&pantalla, pixeles.as_mut_ptr().cast()) }.map_err(|e| Falla::texto(format!("{}", e)))?;
        let mut consola =
            Consola::nueva(lienzo, 1, &mut celdas, 1, FILAS).map_err(|e| Falla::texto(format!("{}", e)))?;
        consola.limpiar();
        for texto in escrituras {
            let _ = consola.write_str(texto);
        }
        let posicion = consola.posicion();
        let borde = |fila: usize| pixeles[fila * PIXELES_FILA..(fila + 1) * PIXELES_FILA].iter().all(|p| *p == AJENO);
        exigir(borde(0) && borde(FILAS + 1), || "se dibujó fuera de la región".into())?;
        Ok(Vista { celdas, posicion, pixeles })
    }

    fn renglones(&self) -> Vec<String> {
        self.celdas
            .chunks(COLUMNAS)
            .map(|fila| String::from(fila.iter().map(|c| c.caracter).collect::<String>().trim_end()))
            .collect()
    }
}

fn consola_en_memoria() -> R {
    // Lo escrito, los renglones que deben quedar y dónde queda el cursor.
    let casos: [(&str, [&str; FILAS], (usize, usize)); 12] = [
        ("hola\x1b[2;3Hx", ["hola", "  x", "", ""], (1, 3)),
        ("a\x1b[Hb", ["b", "", "", ""], (0, 1)),
        ("\x1b[99;99H", ["", "", "", ""], (3, 19)),
        ("\x1b[99;99H\x1b[99A\x1b[99D\x1b[2B\x1b[5C*", ["", "", "     *", ""], (2, 6)),
        ("\x1b[99B\x1b[99Cz", ["", "", "", "                   z"], (3, 20)),
        ("abcdef\x08\x08X", ["abcdXf", "", "", ""], (0, 5)),
        ("abcdef\x1b[3D\x1b[K", ["abc", "", "", ""], (0, 3)),
        ("uno\ndos\ntres\x1b[2;2H\x1b[J", ["uno", "d", "", ""], (1, 1)),
        ("uno\ndos\x1b[2Jtres", ["tres", "", "", ""], (0, 4)),
        ("1\n2\n3\n4\n5", ["2", "3", "4", "5"], (3, 1)),
        ("\x1b[?7h\x1b[5n\x1b[>0cbien", ["bien", "", "", ""], (0, 4)),
        ("a\x1b[3\x1b[2Cb", ["a  b", "", "", ""], (0, 4)),
    ];
    for (texto, renglones, posicion) in casos {
        let v = Vista::de(core::iter::once(texto))?;
        exigir(v.renglones() == renglones && v.posicion == posicion, || {
            format!("{:?} dejó {:?} con el cursor en {:?}", texto, v.renglones(), v.posicion)
        })?;
        let partido = Vista::de(texto.split_inclusive(|_: char| true))?;
        exigir(partido == v, || format!("{:?} escrito de a un carácter no quedó igual", texto))?;
        // El cursor visible en cada paso, y quitado al final: ni un píxel de más.
        let con_cursor = ["\x1b[?25h"].into_iter().chain(texto.split_inclusive(|_: char| true));
        let encendido = Vista::de(con_cursor.clone())?;
        exigir(encendido.celdas == v.celdas && encendido.pixeles != v.pixeles, || {
            format!("{:?} con el cursor visible: no se ve, o entró a las celdas", texto)
        })?;
        let apagado = Vista::de(con_cursor.chain(["\x1b[?25l"]))?;
        exigir(apagado == v, || format!("{:?}: el cursor dejó rastros", texto))?;
    }
    let v = Vista::de(core::iter::once("\x1b[1;31mr\x1b[0;7mi\x1b[27;44mn\x1b[mo"))?;
    let colores: Vec<(Color, Color)> = v.celdas[..4].iter().map(|c| (c.frente, c.fondo)).collect();
    exigir(
        colores
            == [
                (Color::ROJO_CLARO, Color::FONDO),
                (Color::FONDO, Color::TEXTO),
                (Color::TEXTO, Color::AZUL),
                (Color::TEXTO, Color::FONDO),
            ],
        || format!("los colores quedaron {:?}", colores),
    )?;
    Ok(dice(
        format!("escribió {} textos con secuencias en una consola de {}×{} en memoria, de una vez y de a un carácter", casos.len() + 1, COLUMNAS, FILAS),
        "celdas, cursor y píxeles como debían; el cursor visible no deja rastros y nada sale de la región",
    ))
}

fn consola_real() -> R {
    let (columnas, filas) = nv::consola::tamano().en("ConsolaInfo")?;
    exigir(columnas >= 40 && filas >= 10, || format!("la consola dice medir {}×{}", columnas, filas))?;
    // Todo en el mismo renglón: lo escrito se borra y el resultado sigue donde iba.
    nv::consola::escribir("\x1b[?25h\x1b[7mborrar\x1b[27m").en("ConsolaEscribir")?;
    // Una secuencia partida entre dos escrituras.
    nv::consola::escribir("\x1b[6").en("ConsolaEscribir")?;
    nv::consola::escribir("D\x1b[K\x1b[?25l\x1b[0m").en("ConsolaEscribir")?;
    Ok(dice(
        "pidió el tamaño, mostró el cursor, escribió «borrar» invertido y lo borró con `D` y `K`",
        format!("{} columnas × {} filas", columnas, filas),
    ))
}

fn registro(ctx: &Ctx) -> R {
    let raiz = ctx.raiz()?;
    let mut bufer = vec![0u8; 4096];
    let mut secuencia = 0;
    loop {
        let (leidos, siguiente) = raiz.registro_leer(secuencia, &mut bufer).en("RegistroLeer")?;
        if leidos == 0 {
            break;
        }
        secuencia = siguiente;
    }
    nv::consola::escribir("\x1b[36mancla\x1b[0m-\x1b[?25h\x1b[?25lregistro\x1b[14D\x1b[K").en("ConsolaEscribir")?;
    let (leidos, _) = raiz.registro_leer(secuencia, &mut bufer).en("RegistroLeer")?;
    let marca: &[u8] = b": ancla-registro";
    exigir(bufer[..leidos].windows(marca.len()).any(|v| v == marca), || {
        "el texto no apareció limpio en el registro del núcleo".into()
    })?;
    Ok(dice("escribió «ancla-registro» con colores, cursor y borrado en medio", "en el registro quedó solo el texto"))
}
