//! Lo de `[terminal]` y `[terminal.PERFIL]` leído una vez, para no volver a
//! leer texto en cada cuadro.

use alloc::string::String;
use alloc::vec::Vec;

use dibujo::rejilla::{Apariencia, Ayudas, Capacidades, leer_color, leer_rango};
use entorno::ajustes::{Ajustes, Objeto};
use entorno::configuracion::color;

pub fn texto(o: &Objeto<'_>, clave: &str, fabrica: &str) -> String {
    String::from(o.texto(clave).filter(|v| !v.is_empty()).unwrap_or(fabrica))
}

fn lista(o: &Objeto<'_>, clave: &str, fabrica: &str) -> Vec<String> {
    texto(o, clave, fabrica).split(',').map(|x| String::from(x.trim())).filter(|x| !x.is_empty()).collect()
}

fn entero(o: &Objeto<'_>, clave: &str, fabrica: i64) -> i32 {
    o.entero(clave, fabrica).clamp(-1, 1_000_000) as i32
}

/// `8`, `8 12` o `8 12 8 12`: arriba, derecha, abajo, izquierda.
fn lados(t: &str) -> Option<[i32; 4]> {
    let v: Vec<i32> = t.split_whitespace().filter_map(|x| x.parse::<i32>().ok()).map(|x| x.clamp(0, 2000)).collect();
    match v[..] {
        [a] => Some([a; 4]),
        [a, b] => Some([a, b, a, b]),
        [a, b, c] => Some([a, b, c, b]),
        [a, b, c, d] => Some([a, b, c, d]),
        _ => None,
    }
}

fn zlib(d: &[u8], tope: usize) -> Option<Vec<u8>> {
    compresion::zlib::descomprimir(d, tope).ok()
}

fn imagen(d: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    let mut i = letras::imagen::abrir(d).ok()?;
    if i.cuadros.is_empty() {
        return None;
    }
    Some((i.ancho, i.alto, i.cuadros.swap_remove(0).pixeles))
}

#[derive(Clone, Debug)]
pub struct Letras {
    /// Normal, negrita, cursiva y negrita cursiva; vacía = la que toque.
    pub familias: [Vec<String>; 4],
    /// En puntos; 0 = 16.
    pub tamano: i32,
    pub ligaduras: bool,
    pub ligaduras_en_cursor: bool,
    pub rasgos: Vec<([u8; 4], u32)>,
    pub ancho_celda: i32,
    pub alto_renglon: i32,
    pub linea_base: i32,
    pub subrayado_lugar: i32,
    pub subrayado_grosor: i32,
    pub tachado_lugar: i32,
    pub huecos: i32,
    pub ondulado_grueso: bool,
    pub ondulado_denso: bool,
    pub cajas_exactas: bool,
    pub simbolos: Vec<(u32, u32, String)>,
}

#[derive(Clone, Debug)]
pub struct Cursor {
    pub sin_foco: String,
    pub color: Option<u32>,
    pub texto: Option<u32>,
    pub grosor_barra: i32,
    pub grosor_subrayado: i32,
    pub parpadeo: u64,
    pub parpadeo_deja: u64,
    pub curva: String,
    pub estela: u64,
    pub estela_minimo: u64,
    pub estela_umbral: i32,
    pub estela_color: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Barra {
    pub cuando: String,
    pub manejable: bool,
    pub salta: bool,
    pub ancho: i32,
    pub ancho_encima: i32,
    pub opacidad: i32,
    pub pista_opacidad: i32,
    pub pista_encima: i32,
    pub radio: i32,
    pub separacion: i32,
    pub alto_minimo: i32,
    pub agarre: i32,
    pub color: Option<u32>,
    pub pista_color: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Raton {
    /// Segundos en milésimas.
    pub oculta_espera: u64,
    pub oculta_al_escribir: bool,
    pub puntero: String,
    pub puntero_capturado: String,
    pub copiar_al_elegir: bool,
    pub quitar_espacios: String,
    pub copiar_uniendo: bool,
    pub caracteres_palabra: String,
    pub doble_intervalo: u64,
    pub pegar_confirmar: Vec<String>,
    pub pegar_citar_urls: bool,
    pub enfocar: bool,
}

#[derive(Clone, Debug)]
pub struct Enlaces {
    pub reconocer: bool,
    pub prefijos: Vec<String>,
    pub excluidos: String,
    pub color: Option<u32>,
    pub estilo: u8,
    pub abrir: String,
    pub osc8: bool,
    pub mostrar_destino: bool,
    pub subrayar: bool,
}

#[derive(Clone, Debug)]
pub struct Campana {
    pub sonido: bool,
    pub archivo: String,
    pub visual: u64,
    pub color: Option<u32>,
    pub pestana: bool,
    pub orden: String,
    pub atencion: bool,
    pub aviso_orden: String,
    pub aviso_segundos: u64,
    pub aviso_programa: String,
}

#[derive(Clone, Debug)]
pub struct Pestanas {
    pub lugar: String,
    pub estilo: String,
    pub powerline: String,
    pub minimo: usize,
    pub alinear: String,
    pub boton_nueva: bool,
    pub al_cerrar: String,
    pub desvanecido: Vec<u32>,
    pub separador: String,
    pub actividad: String,
    pub titulo_maximo: usize,
    pub renglones: i32,
    pub titulo: String,
    pub titulo_activa: String,
    pub margen: i32,
    pub margen_extremos: i32,
    pub filtro: String,
    /// (frente, fondo, estilo) de la activa y de las demás.
    pub activa: (u32, u32, String),
    pub inactiva: (u32, u32, String),
    pub fondo: Option<u32>,
    pub margen_color: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Divisiones {
    pub acomodos: Vec<String>,
    pub sesgo: i32,
    pub completas: usize,
    pub espejo: bool,
    pub eje: String,
    pub iguala_al_cerrar: bool,
    pub proporcional: bool,
    pub paso_columnas: i32,
    pub paso_renglones: i32,
    pub borde: i32,
    pub borde_minimo: bool,
    pub borde_radio: i32,
    pub borde_con_una: bool,
    pub borde_activo: u32,
    pub borde_inactivo: u32,
    pub borde_campana: u32,
    pub margen: [i32; 4],
    pub margen_unica: [i32; 4],
    pub margen_colapsar: bool,
    pub relleno: [i32; 4],
    pub relleno_unica: [i32; 4],
    pub centrado: bool,
    pub sobrante_color: Option<u32>,
    pub texto_inactivo: u32,
    pub logo: String,
    pub logo_lugar: String,
    pub logo_opacidad: u32,
    pub logo_tamano: i32,
    pub numeros: Vec<char>,
    pub confirmar_cierre: i32,
    pub barra_titulo: String,
    pub barra_titulo_minimo: usize,
    pub titulo_panel: String,
    pub titulo_panel_activo: String,
    pub titulo_activo: (u32, u32),
    pub titulo_inactivo: (u32, u32),
    pub titulo_alinear: String,
}

#[derive(Clone, Debug)]
pub struct Colores {
    /// La pintura escrita para el fondo; vacía = la de la ventana.
    pub fondo: String,
    pub seleccion_fondo: Option<u32>,
    pub seleccion_frente: Option<u32>,
    pub marcas: [(u32, u32); 3],
    pub opacidad: u32,
    /// (color, opacidad en por ciento).
    pub transparentes: Vec<(u32, u32)>,
    pub tinte: u32,
    pub tinte_huecos: u32,
}

#[derive(Clone, Debug)]
pub struct Opciones {
    pub apariencia: Apariencia,
    pub capacidades: Capacidades,
    pub letras: Letras,
    pub cursor: Cursor,
    pub barra: Barra,
    pub rueda_renglones: i32,
    pub rueda_suave: u64,
    pub editor_renglones: usize,
    pub progreso: String,
    pub raton: Raton,
    pub enlaces: Enlaces,
    pub campana: Campana,
    pub pestanas: Pestanas,
    pub divisiones: Divisiones,
    pub colores: Colores,
    pub avisos_filtro: String,
    pub programa: String,
    pub cerrar_al_terminar: bool,
}

impl Opciones {
    /// Las del perfil (`""` = las de todos).
    pub fn de(a: &Ajustes, perfil: &str) -> Opciones {
        let o = a.objeto("terminal", perfil, "");
        let t = |k: &str, f: &str| texto(&o, k, f);
        let n = |k: &str, f: i64| entero(&o, k, f);
        let c = |k: &str| o.texto(k).and_then(color);
        let cd = |k: &str, f: u32| o.texto(k).and_then(color).unwrap_or(f);
        let si = |k: &str, f: bool| o.si(k, f);
        let fam = |k: &str| lista(&o, k, "");
        let ligaduras = t("ligaduras", "si");
        let rasgos = lista(&o, "rasgos", "")
            .iter()
            .filter_map(|r| {
                let (nombre, v) = r.split_once('=').unwrap_or((r, "1"));
                Some((<[u8; 4]>::try_from(nombre.trim().as_bytes()).ok()?, v.trim().parse().ok()?))
            })
            .collect();
        let simbolos = lista(&o, "simbolos", "")
            .iter()
            .filter_map(|p| {
                let (r, familia) = p.split_once('=')?;
                let (a, b) = leer_rango(r.trim())?;
                Some((a, b, String::from(familia.trim())))
            })
            .collect();
        let lado = |k: &str, f: [i32; 4]| o.texto(k).and_then(lados).unwrap_or(f);
        let margen = lado("margen", [0; 4]);
        let relleno = lado("relleno", [4, 9, 4, 4]);
        let imagenes = si("imagenes", true);
        let capacidades = Capacidades {
            imagenes: imagenes.then_some(Ayudas { imagen, zlib }),
            sixel: imagenes,
            memoria_de_fotos: (n("imagenes_memoria", 64).clamp(1, 512) as usize) << 20,
            teclado: si("teclado_kitty", true),
            colores: si("colores_programas", true),
            portapapeles_escribir: si("portapapeles_escribir", false),
            portapapeles_leer: si("portapapeles_leer", false),
            portapapeles_maximo: (n("portapapeles_maximo", 1024).clamp(1, 65536) as usize) << 10,
            avisos: si("avisos_programas", false),
            titulo: si("titulo_programa", true),
        };
        let transparentes = lista(&o, "fondos_transparentes", "")
            .iter()
            .filter_map(|p| {
                let (col, op) = p.split_once('@').unwrap_or((p, "100"));
                Some((leer_color(col.trim())?, op.trim().parse().ok()?))
            })
            .collect();
        Opciones {
            apariencia: Apariencia::de(a, perfil),
            capacidades,
            letras: Letras {
                familias: [fam("letra"), fam("letra_negrita"), fam("letra_cursiva"), fam("letra_negrita_cursiva")],
                tamano: (o.milesimas("letra_tamano", 0) / 1000).clamp(0, 512) as i32,
                ligaduras: ligaduras != "no",
                ligaduras_en_cursor: ligaduras != "cursor",
                rasgos,
                ancho_celda: n("ancho_celda", 100),
                alto_renglon: n("alto_renglon", 100),
                linea_base: o.entero("linea_base", 0).clamp(-64, 64) as i32,
                subrayado_lugar: o.entero("subrayado_lugar", 0).clamp(-64, 64) as i32,
                subrayado_grosor: n("subrayado_grosor", 0),
                tachado_lugar: o.entero("tachado_lugar", 0).clamp(-64, 64) as i32,
                huecos: n("subrayado_huecos", 0),
                ondulado_grueso: t("ondulado", "fino") == "grueso",
                ondulado_denso: si("ondulado_denso", false),
                cajas_exactas: si("cajas_exactas", false),
                simbolos,
            },
            cursor: Cursor {
                sin_foco: t("cursor_sin_foco", "hueco"),
                color: c("cursor_color"),
                texto: c("cursor_texto"),
                grosor_barra: n("cursor_grosor_barra", 2),
                grosor_subrayado: n("cursor_grosor_subrayado", 2),
                parpadeo: n("cursor_parpadeo", 0).max(0) as u64,
                parpadeo_deja: n("cursor_parpadeo_deja", 15).max(0) as u64 * 1000,
                curva: t("cursor_curva", "lineal"),
                estela: n("cursor_estela", 0).max(0) as u64,
                estela_minimo: n("cursor_estela_minimo", 0).max(0) as u64,
                estela_umbral: n("cursor_estela_umbral", 2),
                estela_color: c("cursor_estela_color"),
            },
            barra: Barra {
                cuando: t("barra", "nunca"),
                manejable: si("barra_manejable", true),
                salta: si("barra_salta", true),
                ancho: n("barra_ancho", 5),
                ancho_encima: n("barra_ancho_encima", 8),
                opacidad: n("barra_opacidad", 80),
                pista_opacidad: n("barra_pista_opacidad", 0),
                pista_encima: n("barra_pista_encima", 20),
                radio: n("barra_radio", 3),
                separacion: n("barra_separacion", 2),
                alto_minimo: n("barra_alto_minimo", 24),
                agarre: n("barra_agarre", 6),
                color: c("barra_color"),
                pista_color: c("barra_pista_color"),
            },
            rueda_renglones: n("rueda_renglones", 1).max(1),
            rueda_suave: n("rueda_suave", 0).max(0) as u64,
            editor_renglones: n("editor_renglones", 0).max(0) as usize,
            progreso: t("progreso", "no"),
            raton: Raton {
                oculta_espera: o.milesimas("raton_oculta_espera", 0).max(0) as u64,
                oculta_al_escribir: si("raton_oculta_al_escribir", false),
                puntero: t("puntero", "flecha"),
                puntero_capturado: t("puntero_capturado", "flecha"),
                copiar_al_elegir: si("copiar_al_elegir", false),
                quitar_espacios: t("quitar_espacios", "siempre"),
                copiar_uniendo: si("copiar_uniendo", false),
                caracteres_palabra: t("caracteres_palabra", "@-./_~?&=%+#"),
                doble_intervalo: n("doble_intervalo", 400).max(50) as u64,
                pegar_confirmar: lista(&o, "pegar_confirmar", ""),
                pegar_citar_urls: si("pegar_citar_urls", false),
                enfocar: si("enfocar_con_raton", false),
            },
            enlaces: Enlaces {
                reconocer: si("enlaces", false),
                prefijos: lista(&o, "enlaces_prefijos", "http://,https://,file://,ftp://,mailto:"),
                excluidos: t("enlaces_excluidos", ""),
                color: c("enlaces_color"),
                estilo: match t("enlaces_estilo", "recto").as_str() {
                    "nada" => 0,
                    "doble" => 2,
                    "ondulado" => 3,
                    "puntos" => 4,
                    "rayas" => 5,
                    _ => 1,
                },
                abrir: t("enlaces_abrir", ""),
                osc8: si("enlaces_osc8", true),
                mostrar_destino: si("enlaces_mostrar_destino", true),
                subrayar: si("enlaces_subrayar", false),
            },
            campana: Campana {
                sonido: si("campana_sonido", false),
                archivo: t("campana_archivo", ""),
                visual: n("campana_visual", 0).max(0) as u64,
                color: c("campana_color"),
                pestana: si("campana_pestana", false),
                orden: t("campana_orden", ""),
                atencion: si("campana_atencion", false),
                aviso_orden: t("aviso_orden", "nunca"),
                aviso_segundos: n("aviso_orden_segundos", 5).max(0) as u64,
                aviso_programa: t("aviso_orden_programa", ""),
            },
            pestanas: Pestanas {
                lugar: t("pestanas_lugar", "abajo"),
                estilo: t("pestanas_estilo", "desvanecido"),
                powerline: t("pestanas_powerline", "angulo"),
                minimo: n("pestanas_minimo", 2).max(1) as usize,
                alinear: t("pestanas_alinear", "izquierda"),
                boton_nueva: si("pestanas_boton_nueva", false),
                al_cerrar: t("pestanas_al_cerrar", "anterior"),
                desvanecido: lista(&o, "pestanas_desvanecido", "25,50,75,100").iter().filter_map(|x| x.parse().ok()).take(16).collect(),
                separador: t("pestanas_separador", "┇"),
                actividad: t("pestanas_actividad", ""),
                titulo_maximo: n("pestanas_titulo_maximo", 0).max(0) as usize,
                renglones: n("pestanas_titulo_renglones", 1).clamp(1, 4),
                titulo: t("pestanas_titulo", "{campana}{actividad}{titulo}"),
                titulo_activa: t("pestanas_titulo_activa", ""),
                margen: n("pestanas_margen", 0).max(0),
                margen_extremos: n("pestanas_margen_extremos", 0).max(0),
                filtro: t("pestanas_filtro", ""),
                activa: (cd("pestana_activa_frente", 0xff00_0000), cd("pestana_activa_fondo", 0xffee_eeee), t("pestana_activa_estilo", "negrita_cursiva")),
                inactiva: (cd("pestana_inactiva_frente", 0xff44_4444), cd("pestana_inactiva_fondo", 0xff99_9999), t("pestana_inactiva_estilo", "normal")),
                fondo: c("pestanas_fondo"),
                margen_color: c("pestanas_margen_color"),
            },
            divisiones: Divisiones {
                acomodos: lista(&o, "acomodos", "divisiones,alto,ancho,rejilla,horizontal,vertical,apilado"),
                sesgo: n("acomodo_sesgo", 50).clamp(10, 90),
                completas: n("acomodo_completas", 1).max(1) as usize,
                espejo: si("acomodo_espejo", false),
                eje: t("division_eje", "horizontal"),
                iguala_al_cerrar: si("division_iguala_al_cerrar", false),
                proporcional: si("division_proporcional", false),
                paso_columnas: n("paso_columnas", 2).max(1),
                paso_renglones: n("paso_renglones", 2).max(1),
                borde: n("borde_ancho", 1).max(0),
                borde_minimo: si("borde_minimo", true),
                borde_radio: n("borde_radio", 0).max(0),
                borde_con_una: si("borde_con_una", false),
                borde_activo: cd("borde_activo", 0xff00_ff00),
                borde_inactivo: cd("borde_inactivo", 0xffcc_cccc),
                borde_campana: cd("borde_campana", 0xffff_5a00),
                margen,
                margen_unica: lado("margen_unica", margen),
                margen_colapsar: si("margen_colapsar", false),
                relleno,
                relleno_unica: lado("relleno_unica", relleno),
                centrado: t("relleno_sobrante", "") == "centro",
                sobrante_color: c("relleno_sobrante_color"),
                texto_inactivo: n("texto_inactivo", 100).clamp(0, 100) as u32,
                logo: t("logo", ""),
                logo_lugar: t("logo_lugar", "abajo_derecha"),
                logo_opacidad: n("logo_opacidad", 50).clamp(0, 100) as u32,
                logo_tamano: n("logo_tamano", 0).clamp(0, 100),
                numeros: t("numeros_elegir", "1234567890ABCDEFGHIJKLMNOPQRSTUVWXYZ").chars().collect(),
                confirmar_cierre: o.entero("confirmar_cierre", 0).clamp(-1, 1000) as i32,
                barra_titulo: t("barra_titulo", "no"),
                barra_titulo_minimo: n("barra_titulo_minimo", 2).max(1) as usize,
                titulo_panel: t("titulo_panel", "{titulo}"),
                titulo_panel_activo: t("titulo_panel_activo", ""),
                titulo_activo: (cd("titulo_activo_frente", 0xff00_0000), cd("titulo_activo_fondo", 0xffee_eeee)),
                titulo_inactivo: (cd("titulo_inactivo_frente", 0xff44_4444), cd("titulo_inactivo_fondo", 0xff99_9999)),
                titulo_alinear: t("titulo_alinear", "centro"),
            },
            colores: Colores {
                fondo: t("fondo", ""),
                seleccion_fondo: c("seleccion_fondo"),
                seleccion_frente: c("seleccion_frente"),
                marcas: [
                    (cd("marca1_frente", 0xff00_0000), cd("marca1_fondo", 0xff98_d3cb)),
                    (cd("marca2_frente", 0xff00_0000), cd("marca2_fondo", 0xfff2_dcd3)),
                    (cd("marca3_frente", 0xff00_0000), cd("marca3_fondo", 0xfff2_74bc)),
                ],
                opacidad: n("fondo_opacidad", 100).clamp(0, 100) as u32,
                transparentes,
                tinte: n("fondo_tinte", 0).clamp(0, 100) as u32,
                tinte_huecos: n("fondo_tinte_huecos", 100).clamp(0, 100) as u32,
            },
            avisos_filtro: t("avisos_filtro", ""),
            programa: t("programa", ""),
            cerrar_al_terminar: si("cerrar_al_terminar", true),
        }
    }
}
