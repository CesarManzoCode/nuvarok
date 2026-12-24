//! Las distribuciones que se ofrecen, como datos: agregar una es agregar su
//! entrada aquí y, si su forma de llegar es otra, una receta.

/// Una clave pública que viene con el programa y la huella que se le exige.
#[derive(Clone, Copy)]
pub struct Clave {
    pub datos: &'static [u8],
    pub huella: &'static str,
}

/// La imagen de arranque de Arch: un `.tar.zst` firmado.
pub struct Arranque {
    pub claves: &'static [Clave],
    /// Carpetas con `sha256sums.txt`, la imagen y su `.sig`.
    pub espejos: &'static [&'static str],
    /// Los `Server =` que se dejan puestos.
    pub repositorios: &'static [&'static str],
}

/// El archivo de paquetes de Debian.
pub struct Archivo {
    pub claves: &'static [Clave],
    pub espejos: &'static [&'static str],
    pub suite: &'static str,
    pub arquitectura: &'static str,
    /// Además de los esenciales y requeridos.
    pub paquetes: &'static [&'static str],
    pub seguridad: &'static str,
}

/// La imagen de contenedor (OCI) de Fedora.
pub struct Contenedor {
    /// Versiones de la más nueva a la más vieja, cada una con su clave.
    pub versiones: &'static [(u32, Clave)],
    /// Carpetas `releases/`.
    pub espejos: &'static [&'static str],
}

pub enum Receta {
    Arranque(Arranque),
    Archivo(Archivo),
    Contenedor(Contenedor),
}

pub struct Distro {
    pub id: &'static str,
    pub nombre: &'static str,
    pub gestor: &'static str,
    pub descripcion: &'static str,
    /// El `PATH` de sus programas.
    pub path: &'static str,
    pub receta: Receta,
}

/// Raíces de confianza de TLS (las de Mozilla).
pub const RAICES: &[u8] = include_bytes!("../claves/raices.pem");

const PATH_UNIDO: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin";

pub static CATALOGO: [Distro; 3] = [
    Distro {
        id: "arch",
        nombre: "Arch Linux",
        gestor: "pacman",
        descripcion: "Lo más nuevo de cada programa, actualizada continuamente.",
        path: PATH_UNIDO,
        receta: Receta::Arranque(Arranque {
            claves: &[Clave { datos: include_bytes!("../claves/arch.pgp"), huella: "3E80CA1A8B89F69CBA57D98A76A5EF9054449A5C" }],
            espejos: &[
                "https://geo.mirror.pkgbuild.com/iso/latest/",
                "https://mirrors.kernel.org/archlinux/iso/latest/",
                "https://mirror.rackspace.com/archlinux/iso/latest/",
            ],
            repositorios: &[
                "https://geo.mirror.pkgbuild.com/$repo/os/$arch",
                "https://mirrors.kernel.org/archlinux/$repo/os/$arch",
                "https://mirror.rackspace.com/archlinux/$repo/os/$arch",
            ],
        }),
    },
    Distro {
        id: "debian",
        nombre: "Debian estable",
        gestor: "apt",
        descripcion: "Versiones probadas que solo cambian por arreglos.",
        path: "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin",
        receta: Receta::Archivo(Archivo {
            claves: &[
                Clave {
                    datos: include_bytes!("../claves/debian-archivo-13.pgp"),
                    huella: "04B54C3CDCA79751B16BC6B5225629DF75B188BD",
                },
                Clave {
                    datos: include_bytes!("../claves/debian-publicacion-13.pgp"),
                    huella: "41587F7DB8C774BCCF131416762F67A0B2C39DE4",
                },
                Clave {
                    datos: include_bytes!("../claves/debian-archivo-12.pgp"),
                    huella: "B8B80B5B623EAB6AD8775C45B7C5D7D6350947F8",
                },
            ],
            espejos: &["http://deb.debian.org/debian/", "http://ftp.us.debian.org/debian/", "http://ftp.de.debian.org/debian/"],
            suite: "stable",
            arquitectura: "amd64",
            paquetes: &["apt", "sudo"],
            seguridad: "http://security.debian.org/debian-security",
        }),
    },
    Distro {
        id: "fedora",
        nombre: "Fedora",
        gestor: "dnf",
        descripcion: "Versiones nuevas cada seis meses, con dnf.",
        path: PATH_UNIDO,
        receta: Receta::Contenedor(Contenedor {
            versiones: &[
                (46, Clave { datos: include_bytes!("../claves/fedora-46.pgp"), huella: "D924B10D3E810DABDD8B56B596E7E91491211FCE" }),
                (45, Clave { datos: include_bytes!("../claves/fedora-45.pgp"), huella: "4F50A6114CD5C6976A7F1179655A4B02F577861E" }),
            ],
            espejos: &[
                "https://download.fedoraproject.org/pub/fedora/linux/releases/",
                "https://dl.fedoraproject.org/pub/fedora/linux/releases/",
            ],
        }),
    },
];

pub fn buscar(id: &str) -> Option<&'static Distro> {
    CATALOGO.iter().find(|d| d.id == id)
}
