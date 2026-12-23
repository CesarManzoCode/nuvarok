---
id: linux-procesos
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/procesos.rs, usuario/linux/src/procesos/, usuario/linux/src/memoria.rs, usuario/linux/src/memoria/, usuario/linux/src/hilo.rs, usuario/linux/src/proceso.rs
depende_de: [biblioteca, comun, llamadas, memoria, linux-sistema]
decisiones: [D-011, D-021, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/linux/src/procesos/copia.rs#copiar
    huella: ""
    motivo: Todo acceso a la memoria de un programa pasa por ahí; el reparo tiene que cubrir justo sus instrucciones.
  - ruta: usuario/linux/src/procesos/carga.rs#confirmar
    huella: ""
    motivo: Punto sin retorno de exec; el orden evita dos hilos del núcleo sobre un mismo Hilo.
  - ruta: usuario/linux/src/procesos/fin.rs#salir_hilo
    huella: ""
    motivo: El orden de la salida decide que nadie se quede esperando y que nada toque memoria ya soltada.
  - ruta: usuario/linux/src/memoria/paso.rs#correr_una
    huella: ""
    motivo: Corre una instrucción del programa fuera de su lugar.
---

# linux-procesos

## Qué hace y qué promete
- Cada espacio de memoria de Linux (`EspacioLinux`) es un proceso del núcleo en la zona de huéspedes, con las manijas y la zona anfitriona compartidas; cada hilo de Linux, un hilo del núcleo que da vueltas en `bucle`: entrar al programa, atender por qué salió, volver.
- `exec` arma el programa nuevo en otro proceso del núcleo con el viejo intacto. Si falla antes de `confirmar`, el programa sigue igual. Después el mismo `Hilo` (o uno nuevo con el número del proceso, si no era el principal) lo sigue un hilo del núcleo nuevo, que arranca lo último que hace el viejo.
- `fork` clona las zonas privadas con copia al escribir; las compartidas son las mismas. El hijo hereda registros, bases y estado vectorial.
- Un hilo solo termina por sí mismo: a los demás se les pide con `morir` y `despertar`. El último deja el proceso en zombi. Los huérfanos van al cosechador más cercano; si no hay, se recogen solos (no hay proceso 1).
- `futex`: claves por memoria y desplazamiento en lo compartido, por espacio y dirección en lo privado. Con herencia de prioridad se le presta al dueño por el futex del núcleo.
- Memoria: el núcleo prohíbe escritura y ejecución a la vez. Una zona con las dos alterna página por página en el fallo; si dos hilos se la disputan, la escritura se corre sola, instrucción por instrucción, en `paso`.
- `seccomp` estricto y por filtros BPF, interpretados; lo que un filtro permite sin mirar argumentos se guarda en una tabla. Sin oyente en otro proceso (`NEW_LISTENER` da `EINVAL`).
- Lo que no existe contesta como un Linux sin eso: espacios de nombres `EPERM`, `CLONE_INTO_CGROUP` `EOPNOTSUPP`, `MAP_HUGETLB` `ENOMEM`, elegir el número de un proceso `EPERM`, `kcmp` de epoll `EOPNOTSUPP`.
- `rseq` se registra con `cpu_id` sin iniciar: el núcleo no dice cuándo cambia de procesador a un hilo, y así las bibliotecas toman su camino normal. Una sección marcada se aborta si la corta una señal o una expulsión.

## Se toca libremente
Los topes y el azar de `carga` y `zonas`, lo que `prctl` solo guarda y devuelve, los errores de lo que no existe.

## No tocar sin revisar
- `copiar`: devuelve cuántos bytes pudo, exacto; `leer_cadena` y los `iovec` dependen de eso.
- `confirmar` y `relevar`: desde que se arranca el hilo nuevo, el viejo no vuelve a tocar el `Hilo`.
- `salir_hilo`: primero lo que toca memoria del programa (`limpiar_tid`, lista robusta), después soltar la memoria, después los descriptores y al final salir de las tablas.
- `correr_una`: la copia de la instrucción corrige `rip`, la dirección que deja un `call` y los registros que presta.

## Dónde tener más cuidado
- Quien crea un hilo vuelve a mirar `saliendo` y `ejecutando` después de ponerlo en la lista: el que los cuenta pudo no verlo.
- `EspacioLinux::entrar` y `salir` cuentan los hilos; con el último se vacía la zona de huéspedes, aunque `/proc` tenga todavía el objeto.
- No se pregunta el tamaño de un archivo ni se suelta uno con el candado de las zonas tomado: puede contestar otra pieza.
- Un archivo mapeado que creció se vuelve a mapear en el fallo; antes de eso, pasar de su fin da `SIGBUS`.
- La tabla de descriptores compartida se separa sin cerrar nada (`separar_descriptores`): cerrar soltaría los candados de archivo del proceso.

## Pruebas
Ninguna automática todavía; se prueba con los programas de una distribución.
