---
id: rednube
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/rednube
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# rednube

Lo que comparten los módulos `ctl-red-mlx4`, `ctl-red-mlx5`, `ctl-red-ena` y
`ctl-red-gve`. No toca ningún aparato. Investigación:
[I-081](../investigacion/externa/I-081.md).

## Qué hace y qué promete
- `analizar`: dónde empiezan las cabeceras de una trama (con hasta dos
  etiquetas, IPv4 o IPv6 con extensiones, TCP o UDP). No falla: lo que no
  reconoce queda en cero y un fragmento no tiene capa 4.
- `revisar_envio`: un `Envio` que pide algo fuera de las capacidades o con
  desplazamientos fuera de la trama se rechaza antes de llegar al chip.
- `seudocabecera_sin_largo` para segmentar; `mac_valida`, `mac_al_azar`,
  `texto_mac`; `CLAVE_RSS` e `indireccion`.
- `Vigia`: una cola con pendientes que no termina nada en 5 s está colgada.
- `Reinicios`: a lo sumo 4 en un minuto.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
`CLAVE_RSS` es la de la verificación publicada; ENA la entrega al revés.

## Dónde tener más cuidado
`analizar` lee datos que vienen de programas: todo acceso se comprueba.

## Pruebas
No hay. No se ha compilado.
