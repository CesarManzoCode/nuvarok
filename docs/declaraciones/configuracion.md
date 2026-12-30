---
id: configuracion
tipo: declaracion
capa: pieza
codigo: usuario/configuracion
depende_de: [comun, biblioteca, entorno, archivos, usuarios, teclado]
decisiones: [D-009, D-029, D-033, D-035, D-063, D-064, D-065]
errores: [E-236, E-261, E-288, E-452, E-455]
zonas_protegidas:
  - ruta: usuario/configuracion/src/servicio.rs#evaluar
    huella: ""
    motivo: "Decide lo que rige: aquí una clave protegida editada a mano queda pendiente. Saltarse esa comprobación deja quitar las protecciones de la máquina editando un archivo."
  - ruta: usuario/configuracion/src/servicio.rs#cambiar
    huella: ""
    motivo: "Comprueba quién pide el cambio y el super sudo antes de escribir y de aprobar."
---

# configuracion

## Qué hace y qué promete
Todo lo que el usuario decide está en archivos de texto, uno por cosa, y cada cambio se aplica sin reconstruir
([D-033](../decisiones/D-033.md), [D-063](../decisiones/D-063.md); los varios archivos: probado en la máquina real (dicho por César el 2026-12-29)).

- **Dónde:** `/sistema/configuracion/` es de la máquina; `~/.config/nuvarok/` es de cada persona y solo admite lo personal
  (escritorio, colores, ventanas, barras, terminal, programas…). Rige la fábrica, encima la máquina y encima la persona.
  La carpeta personal lleva los enlaces `sistema` y `guia`, y un LEEME. Desde Linux se ve en `/home/PERSONA/.config/nuvarok`,
  y `/sistema/configuracion` en su misma ruta: ahí la alcanza Claude Code.
- **Los archivos:** `aspecto`, `colores`, `escritorio`, `ventanas`, `efectos`, `animaciones`, `fondo`, `barra`, `paneles`,
  `widgets`, `atajos`, `terminal` y `programas`, personales; y uno por tema de la máquina. Solo se leen
  esos: otro `.txt` en la carpeta no vale y se dice como problema ([D-064](../decisiones/D-064.md);
  probado en la máquina real (dicho por César el 2026-12-29)). Una clave vale en cualquiera de ellos.
- **Objetos y estados:** `[tipo.NOMBRE]` y `[tipo.NOMBRE:estado]`. Se busca de lo más propio a lo general, y una clave puede
  heredar de otra (`terminal.fondo` de `programa.fondo`, y esa de `colores.fondo`).
- `[variables]` con `$nombre`.
- Los nombres de antes siguen valiendo como alias. El `/sistema/configuracion.txt` de antes se reparte solo la primera vez y
  queda guardado como `/sistema/configuracion-anterior.txt`. Las claves que escribió el servicio y ya no existen las quita él
  al arrancar ([E-452](../errores/E-452.md)).
- El LEEME dice que cada cosa se cambia en el archivo de su tema y no en uno aparte; el servicio lo pone al día si es suyo.

- `formato`: `[seccion]`, `nombre = valor`, comentarios con `#`. `#` abre un
  comentario al principio de la línea o tras un espacio, salvo que empiece un
  color; por eso un comentario al final de una línea lleva un espacio tras el
  `#`. Editar una clave no toca nada más.
- `esquema`: la única fuente de las claves (tipo, fábrica, si es protegida,
  cuándo se nota, explicación y ejemplos). De ahí salen la comprobación, el
  archivos iniciales (que usa el instalador) y la guía, un archivo por tema en
  `/sistema/configuracion/guia/`. Una clave nueva se agrega solo aquí.
- `pantalla.monitores`, `pantalla.principal`, `pantalla.grafica` y `pantalla.dedicada` van con
  varios monitores o gráficas; la lista de monitores se lee y se escribe con
  `entorno::pantallas`, que es también lo que usan el escritorio y la ventana de pantallas
  (2026-12-26, escrito, sin compilar ni probar).
- `impresion.papel`, `impresion.color` e `impresion.duplex` son lo que propone el diálogo de
  impresión; `impresora` (de fábrica) deja lo de cada impresora. La orden de texto no las usa.
- `servicio`: crea los archivos si faltan (dueño 0, grupo `configuracion` si
  existe, 0664), los mira cada segundo y avisa de las claves que cambiaron. Una
  clave mala conserva su último valor bueno y el problema se dice con su línea.
  Con líneas que no se entienden, las claves que falten tampoco cambian. Un
  archivo sin fin de línea final se lee una vuelta después.
- Cambiar por una conexión: la primera y las que salgan de ella, hasta que se
  identifiquen; identificadas, el dueño o quien tenga `sistema.configurar`.
- Las claves protegidas (`ancla.*`, `sistema.entrada_automatica`, `grafica.*`) piden super
  sudo, también a la primera conexión. Las de `grafica` miran la protección de los aparatos
  (`ancla.aparatos`); las demás, la del sistema. Lo aprobado está en
  `/sistema/ancla/configuracion-aprobada.txt`; si no existe, se aprueba lo que
  haya en el archivo.

El servicio solo decide lo que rige: aplicar cada valor es de quien se suscribe.

Los avisos de cambios a un suscriptor lento se guardan en su buzón y salen cuando hay lugar. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

La sección `wifi` manda sobre la radio solo cuando una clave deja de valer `como_quedo` o
de estar vacía; las redes y contraseñas no van en el archivo, que lo lee cualquiera.
La sección `modem` (radio, itinerancia, operador y APN) sigue la misma regla, y el PIN no va.

Las secciones `camara` y `television` (`permiso`, `permitidos`, `negados`, `preguntar`) mandan
sobre lo que el dueño haya decidido en caliente con [camara](camara.md); `como_quedo` y las
listas vacías dejan lo decidido así.

**Claves de teclado.** Los nombres de distribuciones, reasignaciones y teclas
especiales se validan con [teclado](teclado.md).

## Se toca libremente
Las explicaciones, recetas y claves del esquema.

## No tocar sin revisar
`evaluar` y `cambiar` de `servicio.rs` (ver arriba).

## Dónde tener más cuidado
La sección `medicion` de `sistema.txt` ([D-065](../decisiones/D-065.md); 2026-12-29, sin probar en la máquina real) viene apagada de fábrica y es la que manda: ni la
imagen ni el instalador la encienden, salvo la opción de arranque `medir` ([sistema](sistema.md)).

El servicio atiende en un solo hilo y llama a `ancla` y a `usuarios` dentro de
una petición: `ancla` no puede esperar a `configuracion` mientras atiende un
`VERIFICAR`. Quien entregue una conexión a un programa la identifica antes.

### Lo que falta
- Los archivos personales se crean la primera vez que entra la persona: un tema agregado después al sistema aparece en su guía,
  no como archivo nuevo.

## Pruebas
Sección `configuracion` de `inicio`: edición del formato; cada clave con
explicación, ejemplo y en la guía; creación del archivo y la guía; edición por
fuera con su aviso; clave mala; FIJAR y QUITAR; protegida pendiente hasta el
super sudo; derecho `sistema.configurar`.
