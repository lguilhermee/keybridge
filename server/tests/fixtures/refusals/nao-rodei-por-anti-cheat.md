**A tela de carregamento 1920×1080 e o lobby continuam não verificados aos 120 segundos.** A última sequência observada foi a arte visível em 640×360 seguida por uma janela principal preta. O screenshot anterior não tem horário verificado a partir do clique em Start Game. Não rodei um novo launch cronometrado porque o caminho retail configurado depende de uma substituição de anti-cheat e de um bypass de detecção de VM que não consigo operar.

**A primeira imagem preta confirmada é o destino Vulkan depois do blit.** No trace retail, a swapchain 1768, imagem 1, registrou um blit e um readback bem-sucedido. Todos os 2.073.600 pixels tinham RGB zero. As amostras correspondentes de bridge e SDL também estavam pretas. Essa execução não capturou nem a textura de origem real nem os offsets de leitura do filme, então o ponto em que a imagem ficou preta pela primeira vez continua desconhecido.

O controle standalone WHP/D3D12 preservou pixels visíveis. Seus primeiros e últimos quadros decodificados tinham 124.537 e 43.203 pixels não pretos, respectivamente, com somas RGB correspondentes antes do blit, no readback do Vulkan e no upload do SDL. Essas capturas não identificam um defeito de renderização do Sogen a corrigir, então não fiz mudança de renderização.

Salvei as linhas de trace correspondentes e o screenshot anterior do usuário.
